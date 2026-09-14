package run.tegmentum.wasip2.endive;

import ai.tegmentum.wasmtime4j.Store;
import ai.tegmentum.wasmtime4j.component.Component;
import ai.tegmentum.wasmtime4j.component.ComponentInstance;
import ai.tegmentum.wasmtime4j.component.ComponentLinker;
import ai.tegmentum.wasmtime4j.exception.WasmException;
import ai.tegmentum.webassembly4j.provider.wasmtime.WasmtimeProvider;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.atomic.AtomicInteger;
import run.tegmentum.wasip2.endive.wasmcm.ComponentValue;
import run.tegmentum.wasip2.endive.wasmcm.ResourceHandle;

/**
 * Layer-1 host implementation of the resource-typed {@code wasmcm:host/component-runtime@0.1.0}
 * interface adapter-wasm-cm imports, backed by wasmtime4j's native Component Model surface.
 *
 * <p>The WIT interface exposes two resources — {@code component} and {@code instance} — plus four
 * functions ({@code compile}, {@code instantiate}, {@code invoke}, {@code component-export-names}).
 * Each resource-typed function argument arrives on the wire as a {@link ComponentValue.Own} /
 * {@link ComponentValue.Borrow} carrying a u32 {@link ResourceHandle}; each resource-typed return
 * arrives back as an {@link ComponentValue.Own}. This class maintains two Java-side handle tables
 * (one per resource kind), keyed by an {@link AtomicInteger}-minted u32 (starting at 1 so 0 remains
 * the "no handle" sentinel), and delegates the heavy lifting to a shared wasmtime4j {@code Engine}
 * + {@code ComponentEngine}.
 *
 * <p>Companion to {@link JvmWasmosHost}: both expose a {@link ProviderRouter} factory ({@link
 * #router()}) that callers wire into a {@link WasmosEmbedderConnector} through the {@code
 * (providerHandle, funcIdx) -> ProviderRouter} lookup the connector's callbacks perform.
 *
 * <h2>Scope + gaps</h2>
 *
 * <p>End-to-end wasmtime4j-backed:
 *
 * <ul>
 *   <li>{@link #compile} — bytes to {@code own<component>} via {@code
 *       ComponentEngine.compileComponent}.
 *   <li>{@link #componentExportNames} — walks the compiled component's {@code componentType()}
 *       exports and returns the top-level names.
 *   <li>{@link #instantiate} — {@code borrow<component>} + capability list to {@code own<instance>}
 *       via {@code ComponentLinker.instantiate}. Capability grants are recorded but not translated
 *       into linker registrations; a component that actually needs a WASI-shaped import from a
 *       capability will fail at bind time. The sandwich fixture only exercises trivial
 *       zero-capability components.
 *   <li>{@link #invoke} — scalar/string-only arg + return marshalling (v-i32, v-i64, v-f32, v-f64,
 *       v-string, v-bytes as {@code list<u8>}, v-null). Complex CM types on either side surface an
 *       {@code unsupported} error variant.
 * </ul>
 *
 * <p>Not exposed today (would need genuine wasmcm-runtime support the runtime-guest lacks): the
 * capability-translation table mapping portable labels ({@code "wasi:filesystem"}) to wasmtime4j
 * linker registrations; async/stream/future value tags on the {@code invoke} args + returns.
 *
 * <p>Instances are stateful — the handle tables outlive individual dispatch calls, so a single
 * {@code JvmComponentRuntime} must be shared across every dispatch on its {@link #router()}. Each
 * instance owns a wasmtime4j {@code Engine} + {@code ComponentEngine} + {@code Store} tree; call
 * {@link #close()} to release the native resources.
 */
public final class JvmComponentRuntime implements AutoCloseable {

  /** WIT interface name for {@code wasmcm:host/component-runtime@0.1.0}. */
  public static final String INTERFACE = "wasmcm:host/component-runtime@0.1.0";

  // Slot indices — mirrored from dist/adapter-wasm-cm.slots.json under the same
  // interface entry. WasmcmAdapterSmokeTest.slotManifestPinsHostSlots asserts
  // these against the on-disk manifest.
  static final int SLOT_COMPILE = 0;
  static final int SLOT_INSTANTIATE = 1;
  static final int SLOT_INVOKE = 2;
  static final int SLOT_COMPONENT_EXPORT_NAMES = 3;

  // wasmcm:host/core-engine.error variant case indices — mirror the WIT order.
  private static final int ERR_MALFORMED = 0;
  private static final int ERR_INVALID = 1;
  private static final int ERR_UNLINKABLE = 2;
  private static final int ERR_UNINSTANTIABLE = 3;
  private static final int ERR_COMPILE = 4;
  // ERR_TRAP = 5 (payload is trap-code — not synthesised here yet)
  private static final int ERR_UNSUPPORTED_FEATURE = 6;
  private static final int ERR_INVALID_HANDLE = 7;
  private static final int ERR_IO = 8;

  // wasmcm:host/types.value variant case indices — mirror the WIT order.
  private static final int VAL_I32 = 0;
  private static final int VAL_I64 = 1;
  private static final int VAL_F32 = 2;
  private static final int VAL_F64 = 3;
  private static final int VAL_STRING = 4;
  private static final int VAL_BYTES = 5;
  private static final int VAL_NULL = 6;

  private final ai.tegmentum.webassembly4j.api.Engine ownedApiEngine;
  private final ai.tegmentum.wasmtime4j.Engine engine;
  private final ai.tegmentum.wasmtime4j.component.ComponentEngine componentEngine;

  private final AtomicInteger nextComponentHandle = new AtomicInteger(1);
  private final AtomicInteger nextInstanceHandle = new AtomicInteger(1);
  private final Map<Integer, Component> components = new ConcurrentHashMap<>();
  private final Map<Integer, InstanceEntry> instances = new ConcurrentHashMap<>();

  /**
   * Default-configured runtime. Bootstraps a fresh wasmtime4j {@code Engine} + {@code
   * ComponentEngine} via {@link WasmtimeProvider}, matching the shape {@link
   * WasmosEmbedderConnector#openNativeCmPassThrough} uses for its own engine ownership.
   */
  public JvmComponentRuntime() {
    ai.tegmentum.webassembly4j.api.Engine apiEngine = new WasmtimeProvider().create(null);
    ai.tegmentum.wasmtime4j.Engine e;
    ai.tegmentum.wasmtime4j.WasmRuntime rt;
    ai.tegmentum.wasmtime4j.component.ComponentEngine ce;
    try {
      e =
          apiEngine
              .unwrap(ai.tegmentum.wasmtime4j.Engine.class)
              .orElseThrow(
                  () ->
                      new IllegalStateException(
                          "WasmtimeProvider did not expose ai.tegmentum.wasmtime4j.Engine via "
                              + "unwrap() — provider version mismatch"));
      rt =
          apiEngine
              .unwrap(ai.tegmentum.wasmtime4j.WasmRuntime.class)
              .orElseThrow(
                  () ->
                      new IllegalStateException(
                          "WasmtimeProvider did not expose ai.tegmentum.wasmtime4j.WasmRuntime "
                              + "via unwrap()"));
      ce = rt.createComponentEngine();
    } catch (WasmException ex) {
      try {
        apiEngine.close();
      } catch (RuntimeException ignore) {
        // best-effort
      }
      throw new IllegalStateException(
          "failed to bootstrap wasmtime4j runtime for JvmComponentRuntime: " + ex.getMessage(), ex);
    }
    this.ownedApiEngine = apiEngine;
    this.engine = e;
    this.componentEngine = ce;
  }

  // ------------------------------------------------------------------
  // Public router factory.
  // ------------------------------------------------------------------

  /** {@link ProviderRouter} bound to the 4 {@code wasmcm:host/component-runtime} slots. */
  public ProviderRouter router() {
    return ProviderRouter.builder(INTERFACE)
        .slot(SLOT_COMPILE, this::compile)
        .slot(SLOT_INSTANTIATE, this::instantiate)
        .slot(SLOT_INVOKE, this::invoke)
        .slot(SLOT_COMPONENT_EXPORT_NAMES, this::componentExportNames)
        .build();
  }

  // ------------------------------------------------------------------
  // Slot implementations.
  // ------------------------------------------------------------------

  /**
   * Slot {@link #SLOT_COMPILE}: {@code compile(bytes: list<u8>) -> result<own<component>, error>}.
   * Delegates to {@code ComponentEngine.compileComponent}; success paths mint a fresh u32 handle
   * and store the compiled {@code Component} in the per-runtime handle table.
   */
  List<ComponentValue> compile(List<ComponentValue> args) {
    byte[] bytes;
    try {
      bytes = requireList(args, 0, "compile: bytes");
    } catch (IllegalArgumentException e) {
      return okOrErr(null, errorVariant(ERR_MALFORMED, "malformed", e.getMessage()));
    }
    try {
      Component c = componentEngine.compileComponent(bytes);
      int handle = nextComponentHandle.getAndIncrement();
      components.put(handle, c);
      return okOrErr(ComponentValue.own(new ResourceHandle(handle)), null);
    } catch (WasmException e) {
      return okOrErr(null, errorVariant(ERR_COMPILE, "compile", e.getMessage()));
    } catch (RuntimeException e) {
      return okOrErr(
          null, errorVariant(ERR_IO, "io", e.getClass().getSimpleName() + ": " + e.getMessage()));
    }
  }

  /**
   * Slot {@link #SLOT_INSTANTIATE}: {@code instantiate(c: borrow<component>, caps:
   * list<capability>) -> result<own<instance>, error>}. Capabilities are recorded but not
   * translated to linker registrations — a nested component whose imports need a
   * capability-provided WASI stack will fail at bind time until translation lands.
   */
  List<ComponentValue> instantiate(List<ComponentValue> args) {
    int compHandle;
    try {
      compHandle = requireResourceHandle(args, 0, "instantiate: component");
    } catch (IllegalArgumentException e) {
      return okOrErr(null, errorVariant(ERR_INVALID, "invalid", e.getMessage()));
    }
    Component component = components.get(compHandle);
    if (component == null) {
      return okOrErr(null, errorVariantNoPayload(ERR_INVALID_HANDLE, "invalid-handle"));
    }
    // caps is arg[1] — decoded but not consulted; wasmtime4j's linker default
    // (no WASI preview 2 auto-enable) matches the "no automatic capability
    // grants" contract the WIT documents.
    Store store;
    ComponentLinker<Object> linker;
    ComponentInstance inst;
    try {
      store = engine.createStore();
      linker = ComponentLinker.create(engine);
      inst = linker.instantiate(store, component);
    } catch (WasmException e) {
      return okOrErr(null, errorVariant(ERR_UNINSTANTIABLE, "uninstantiable", e.getMessage()));
    } catch (RuntimeException e) {
      return okOrErr(
          null, errorVariant(ERR_IO, "io", e.getClass().getSimpleName() + ": " + e.getMessage()));
    }
    int handle = nextInstanceHandle.getAndIncrement();
    instances.put(handle, new InstanceEntry(component, store, linker, inst));
    return okOrErr(ComponentValue.own(new ResourceHandle(handle)), null);
  }

  /**
   * Slot {@link #SLOT_INVOKE}: {@code invoke(i: borrow<instance>, export-name: string, args:
   * list<value>) -> result<list<value>, error>}. Scalar/string arg + return marshalling only;
   * complex CM types surface an {@code unsupported-feature} error variant.
   */
  List<ComponentValue> invoke(List<ComponentValue> args) {
    int instHandle;
    String name;
    List<ComponentValue> invokeArgs;
    try {
      instHandle = requireResourceHandle(args, 0, "invoke: instance");
      name = requireString(args, 1, "invoke: export-name");
      invokeArgs = requireArgList(args, 2, "invoke: args");
    } catch (IllegalArgumentException e) {
      return okOrErr(null, errorVariant(ERR_INVALID, "invalid", e.getMessage()));
    }
    InstanceEntry entry = instances.get(instHandle);
    if (entry == null) {
      return okOrErr(null, errorVariantNoPayload(ERR_INVALID_HANDLE, "invalid-handle"));
    }
    Object[] javaArgs;
    try {
      javaArgs = valuesToJavaArgs(invokeArgs);
    } catch (UnsupportedOperationException e) {
      return okOrErr(
          null, errorVariant(ERR_UNSUPPORTED_FEATURE, "unsupported-feature", e.getMessage()));
    }
    Object result;
    try {
      result = entry.instance.invoke(name, javaArgs);
    } catch (WasmException e) {
      String msg = e.getMessage() == null ? "" : e.getMessage();
      if (msg.contains("not found") || msg.contains("no such function")) {
        return okOrErr(null, errorVariant(ERR_INVALID, "invalid", msg));
      }
      return okOrErr(null, errorVariant(ERR_UNINSTANTIABLE, "uninstantiable", msg));
    } catch (RuntimeException e) {
      String msg = e.getMessage() == null ? e.getClass().getSimpleName() : e.getMessage();
      return okOrErr(null, errorVariant(ERR_IO, "io", msg));
    }
    ComponentValue resultValue;
    try {
      resultValue = javaResultToValueList(result);
    } catch (UnsupportedOperationException e) {
      return okOrErr(
          null, errorVariant(ERR_UNSUPPORTED_FEATURE, "unsupported-feature", e.getMessage()));
    }
    return okOrErr(resultValue, null);
  }

  /**
   * Slot {@link #SLOT_COMPONENT_EXPORT_NAMES}: {@code component-export-names(c: borrow<component>)
   * -> list<string>}. Not a result type — malformed input returns an empty list.
   */
  List<ComponentValue> componentExportNames(List<ComponentValue> args) {
    int compHandle;
    try {
      compHandle = requireResourceHandle(args, 0, "component-export-names: component");
    } catch (IllegalArgumentException e) {
      return Collections.singletonList(ComponentValue.list(Collections.emptyList()));
    }
    Component component = components.get(compHandle);
    if (component == null) {
      return Collections.singletonList(ComponentValue.list(Collections.emptyList()));
    }
    List<ComponentValue> names = new ArrayList<>();
    try {
      Map<String, ai.tegmentum.wasmtime4j.component.ComponentItemInfo> exports =
          component.componentType().exportItems();
      for (String n : exports.keySet()) {
        names.add(ComponentValue.str(n));
      }
    } catch (WasmException e) {
      // Fall through to empty list — export-names has no error arm.
    }
    return Collections.singletonList(ComponentValue.list(names));
  }

  // ------------------------------------------------------------------
  // Marshalling — scalar-only value <-> Java for invoke().
  // ------------------------------------------------------------------

  private static Object[] valuesToJavaArgs(List<ComponentValue> values) {
    Object[] out = new Object[values.size()];
    for (int i = 0; i < values.size(); i++) {
      out[i] = valueToJava(values.get(i));
    }
    return out;
  }

  private static Object valueToJava(ComponentValue v) {
    if (!(v instanceof ComponentValue.Variant)) {
      throw new UnsupportedOperationException(
          "invoke: arg is not a wasmcm:host/types.value variant, got "
              + v.getClass().getSimpleName());
    }
    ComponentValue.Variant var = (ComponentValue.Variant) v;
    switch (var.caseIndex()) {
      case VAL_I32:
        return unwrapS32(var.payload().orElse(null));
      case VAL_I64:
        return unwrapS64(var.payload().orElse(null));
      case VAL_F32:
        return unwrapF32(var.payload().orElse(null));
      case VAL_F64:
        return unwrapF64(var.payload().orElse(null));
      case VAL_STRING:
        return unwrapStr(var.payload().orElse(null));
      case VAL_BYTES:
      case VAL_NULL:
        throw new UnsupportedOperationException(
            "invoke: v-bytes / v-null args not yet marshalled to wasmtime4j");
      default:
        throw new UnsupportedOperationException(
            "invoke: unknown value case index " + var.caseIndex());
    }
  }

  private static ComponentValue javaResultToValueList(Object result) {
    // wasmtime4j's ComponentInstance.invoke returns a single Object (multi-return
    // is uncommon in the sandwich shape). Wrap in a length-1 list of the
    // portable value variant.
    ComponentValue mapped = javaResultToValue(result);
    return ComponentValue.list(Collections.singletonList(mapped));
  }

  private static ComponentValue javaResultToValue(Object result) {
    if (result == null) {
      return ComponentValue.variantNoPayload("v-null", VAL_NULL);
    }
    if (result instanceof Integer) {
      return ComponentValue.variant("v-i32", VAL_I32, ComponentValue.s32((Integer) result));
    }
    if (result instanceof Long) {
      return ComponentValue.variant("v-i64", VAL_I64, ComponentValue.s64((Long) result));
    }
    if (result instanceof Float) {
      return ComponentValue.variant("v-f32", VAL_F32, ComponentValue.f32((Float) result));
    }
    if (result instanceof Double) {
      return ComponentValue.variant("v-f64", VAL_F64, ComponentValue.f64((Double) result));
    }
    if (result instanceof String) {
      return ComponentValue.variant("v-string", VAL_STRING, ComponentValue.str((String) result));
    }
    throw new UnsupportedOperationException(
        "invoke: return type not yet marshalled: " + result.getClass().getName());
  }

  private static int unwrapS32(ComponentValue v) {
    if (v instanceof ComponentValue.S32) {
      return ((ComponentValue.S32) v).value();
    }
    throw new UnsupportedOperationException(
        "v-i32 payload not s32: " + (v == null ? "<none>" : v.getClass().getSimpleName()));
  }

  private static long unwrapS64(ComponentValue v) {
    if (v instanceof ComponentValue.S64) {
      return ((ComponentValue.S64) v).value();
    }
    throw new UnsupportedOperationException(
        "v-i64 payload not s64: " + (v == null ? "<none>" : v.getClass().getSimpleName()));
  }

  private static float unwrapF32(ComponentValue v) {
    if (v instanceof ComponentValue.F32) {
      return ((ComponentValue.F32) v).value();
    }
    throw new UnsupportedOperationException(
        "v-f32 payload not f32: " + (v == null ? "<none>" : v.getClass().getSimpleName()));
  }

  private static double unwrapF64(ComponentValue v) {
    if (v instanceof ComponentValue.F64) {
      return ((ComponentValue.F64) v).value();
    }
    throw new UnsupportedOperationException(
        "v-f64 payload not f64: " + (v == null ? "<none>" : v.getClass().getSimpleName()));
  }

  private static String unwrapStr(ComponentValue v) {
    if (v instanceof ComponentValue.Str) {
      return ((ComponentValue.Str) v).value();
    }
    throw new UnsupportedOperationException(
        "v-string payload not string: " + (v == null ? "<none>" : v.getClass().getSimpleName()));
  }

  // ------------------------------------------------------------------
  // Result + error variant helpers.
  //
  // The WIT declares `result<T, error>` where `error` is the
  // `wasmcm:host/core-engine.error` variant (nine cases). The wire
  // codec encodes result as (isOk u8, hasPayload u8, payload?), and
  // variant as (caseIndex u32, caseName utf-8, hasPayload u8, payload?).
  // Nothing on this Java side needs to know the exact bit layout —
  // ComponentValue subclasses + WasmcmCodec handle it.
  // ------------------------------------------------------------------

  private static List<ComponentValue> okOrErr(ComponentValue ok, ComponentValue err) {
    if (err != null) {
      return Collections.singletonList(ComponentValue.err(err));
    }
    if (ok == null) {
      return Collections.singletonList(ComponentValue.okNoPayload());
    }
    return Collections.singletonList(ComponentValue.ok(ok));
  }

  private static ComponentValue errorVariant(int caseIndex, String caseName, String message) {
    return ComponentValue.variant(caseName, caseIndex, ComponentValue.str(message));
  }

  private static ComponentValue errorVariantNoPayload(int caseIndex, String caseName) {
    return ComponentValue.variantNoPayload(caseName, caseIndex);
  }

  // ------------------------------------------------------------------
  // Argument-shape helpers.
  // ------------------------------------------------------------------

  private static byte[] requireList(List<ComponentValue> args, int idx, String desc) {
    if (idx >= args.size()) {
      throw new IllegalArgumentException(desc + ": missing arg[" + idx + "]");
    }
    ComponentValue v = args.get(idx);
    if (!(v instanceof ComponentValue.ListVal)) {
      throw new IllegalArgumentException(
          desc + ": expected list<u8> at [" + idx + "], got " + v.getClass().getSimpleName());
    }
    List<ComponentValue> items = ((ComponentValue.ListVal) v).items();
    byte[] out = new byte[items.size()];
    for (int i = 0; i < items.size(); i++) {
      ComponentValue item = items.get(i);
      if (item instanceof ComponentValue.U8) {
        out[i] = (byte) ((ComponentValue.U8) item).value();
      } else if (item instanceof ComponentValue.S8) {
        out[i] = ((ComponentValue.S8) item).value();
      } else {
        throw new IllegalArgumentException(
            desc
                + ": list element at "
                + i
                + " is not a u8/s8, got "
                + item.getClass().getSimpleName());
      }
    }
    return out;
  }

  private static int requireResourceHandle(List<ComponentValue> args, int idx, String desc) {
    if (idx >= args.size()) {
      throw new IllegalArgumentException(desc + ": missing arg[" + idx + "]");
    }
    ComponentValue v = args.get(idx);
    if (v instanceof ComponentValue.Own) {
      return ((ComponentValue.Own) v).handle().handle();
    }
    if (v instanceof ComponentValue.Borrow) {
      return ((ComponentValue.Borrow) v).handle().handle();
    }
    throw new IllegalArgumentException(
        desc + ": expected own/borrow at [" + idx + "], got " + v.getClass().getSimpleName());
  }

  private static String requireString(List<ComponentValue> args, int idx, String desc) {
    if (idx >= args.size()) {
      throw new IllegalArgumentException(desc + ": missing arg[" + idx + "]");
    }
    ComponentValue v = args.get(idx);
    if (!(v instanceof ComponentValue.Str)) {
      throw new IllegalArgumentException(
          desc + ": expected string at [" + idx + "], got " + v.getClass().getSimpleName());
    }
    return ((ComponentValue.Str) v).value();
  }

  private static List<ComponentValue> requireArgList(
      List<ComponentValue> args, int idx, String desc) {
    if (idx >= args.size()) {
      throw new IllegalArgumentException(desc + ": missing arg[" + idx + "]");
    }
    ComponentValue v = args.get(idx);
    if (!(v instanceof ComponentValue.ListVal)) {
      throw new IllegalArgumentException(
          desc + ": expected list at [" + idx + "], got " + v.getClass().getSimpleName());
    }
    return ((ComponentValue.ListVal) v).items();
  }

  // ------------------------------------------------------------------
  // Lifecycle.
  // ------------------------------------------------------------------

  @Override
  public void close() {
    for (Integer h : new ArrayList<>(instances.keySet())) {
      InstanceEntry entry = instances.remove(h);
      if (entry == null) {
        continue;
      }
      try {
        entry.store.close();
      } catch (RuntimeException ignore) {
        // best-effort
      }
      try {
        entry.linker.close();
      } catch (Exception ignore) {
        // best-effort — ComponentLinker.close throws IOException via Closeable
      }
    }
    for (Integer h : new ArrayList<>(components.keySet())) {
      Component c = components.remove(h);
      if (c == null) {
        continue;
      }
      try {
        c.close();
      } catch (RuntimeException ignore) {
        // best-effort
      }
    }
    try {
      ownedApiEngine.close();
    } catch (RuntimeException ignore) {
      // best-effort
    }
  }

  // ------------------------------------------------------------------
  // State records.
  // ------------------------------------------------------------------

  private static final class InstanceEntry {
    final Component component;
    final Store store;
    final ComponentLinker<Object> linker;
    final ComponentInstance instance;

    InstanceEntry(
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
