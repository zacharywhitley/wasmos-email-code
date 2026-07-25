package run.tegmentum.wasip2.endive;

import ai.tegmentum.wasmos.embedder.generated.EmbedderCallbacks;
import ai.tegmentum.wasmos.embedder.generated.EmbedderRuntime;
import ai.tegmentum.wasmos.embedder.generated.Error;
import ai.tegmentum.wasmos.embedder.generated.ErrorCode;
import ai.tegmentum.wasmos.embedder.generated.HostProvider;
import ai.tegmentum.wasmos.embedder.generated.ImportSatisfaction;
import ai.tegmentum.wasmos.embedder.generated.RuntimeInstance;
import ai.tegmentum.wasmtime4j.exception.ValidationException;
import ai.tegmentum.wasmtime4j.wit.WitBorrow;
import ai.tegmentum.wasmtime4j.wit.WitEnum;
import ai.tegmentum.wasmtime4j.wit.WitList;
import ai.tegmentum.wasmtime4j.wit.WitOwn;
import ai.tegmentum.wasmtime4j.wit.WitRecord;
import ai.tegmentum.wasmtime4j.wit.WitResult;
import ai.tegmentum.wasmtime4j.wit.WitString;
import ai.tegmentum.wasmtime4j.wit.WitU32;
import ai.tegmentum.wasmtime4j.wit.WitU8;
import ai.tegmentum.wasmtime4j.wit.WitValue;
import ai.tegmentum.webassembly4j.api.ComponentInstance;
import ai.tegmentum.webassembly4j.api.WitCallableResource;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;

/**
 * ADR-008 WIT-native backend for the {@link EmbedderRuntime} SPI.
 *
 * <p>Alternate to {@link WasmcmEmbedderRuntime} (which dispatches through the raw-extern {@link
 * run.tegmentum.wasmcm.endive.WasmcmRuntimeGuestLoader}). Instead of driving {@code
 * wasmcm_runtime_guest.wasm} as a core-Wasm module via the fifteen {@code wasmcm_*} externs, this
 * backend consumes the <em>componentized</em> {@code wasmcm_runtime_guest.component.wasm} blob
 * through {@code webassembly4j}'s {@link ComponentInstance} surface, invoking the {@code
 * wasmos:host/embedder-api@0.1.0} WIT resource methods directly.
 *
 * <h2>Wire shape</h2>
 *
 * <p>Every SPI method maps to a single {@link ComponentInstance#invokeWit} (or, for resource
 * methods, {@link WitCallableResource#invokeMethodWit}) call against a fixed export name. Resources
 * (return / borrow) round-trip as wasmtime4j {@code WitOwn} / {@code WitBorrow} handles the
 * provider surfaces; this class caches them behind opaque {@code long} handles the SPI carriers
 * ({@link HostProvider}, {@link RuntimeInstance}) already speak. The long that survives into {@link
 * HostProvider#handle()} / {@link RuntimeInstance#handle()} is the wasmtime resource table's native
 * handle id, so both round-trip cleanly.
 *
 * <table>
 *   <caption>SPI method &rarr; WIT export</caption>
 *   <tr><th>{@link EmbedderRuntime} method</th>
 *       <th>WIT export invoked on {@link ComponentInstance}</th></tr>
 *   <tr><td>{@link #hostProviderCreate}</td>
 *       <td>{@value #WIT_HOST_PROVIDER_CONSTRUCTOR}</td></tr>
 *   <tr><td>{@link #hostProviderClose}</td>
 *       <td>{@value #WIT_HOST_PROVIDER_DROP}</td></tr>
 *   <tr><td>{@link #runtimeInstanceInstantiate}</td>
 *       <td>{@value #WIT_RUNTIME_INSTANCE_INSTANTIATE}</td></tr>
 *   <tr><td>{@link #runtimeInstanceCallExport}</td>
 *       <td>{@value #WIT_RUNTIME_INSTANCE_CALL_EXPORT}</td></tr>
 *   <tr><td>{@link #runtimeInstanceIntrospect}</td>
 *       <td>{@value #WIT_RUNTIME_INSTANCE_INTROSPECT}</td></tr>
 *   <tr><td>{@link #runtimeInstanceVerifyWorld}</td>
 *       <td>{@value #WIT_RUNTIME_INSTANCE_VERIFY_WORLD}</td></tr>
 *   <tr><td>{@link #runtimeInstanceClose}</td>
 *       <td>{@value #WIT_RUNTIME_INSTANCE_DROP}</td></tr>
 * </table>
 *
 * <p>Additive-migration guarantee (ADR-008 §Per-embedder migration): {@link
 * WasmcmEmbedderRuntime}'s raw-extern path is not touched. Downstream deployments that consume the
 * Endive raw-extern shape (see {@link WasmosEmbedderConnector#open(byte[], EmbedderCallbacks)})
 * keep working unchanged; the new path opens through {@link
 * WasmosEmbedderConnector#openViaComponent}.
 *
 * @see ai.tegmentum.webassembly4j.api.ComponentInstance
 * @see WasmosEmbedderConnector#openViaComponent
 * @see WasmcmEmbedderRuntime
 */
public final class WasmtimeCmEmbedderRuntime implements EmbedderRuntime, AutoCloseable {

  /**
   * Gate flipped when each SPI method's actual {@link ComponentInstance#invokeWit} call is wired
   * end-to-end <em>and</em> the LinkingContext side is complete: the componentized runtime-guest
   * blob imports {@code wasmos:host/embedder-callbacks@0.1.0} (3 fns) <em>and</em> {@code
   * wasmos:host/transport@0.1.0} (~40 fns — the CM-native surface that landed in ADR-010 Phase 2A).
   * Kept as a compile-time constant so the day both sides land, one edit flips the switch and
   * downstream readiness probes see a single source of truth.
   *
   * <p><b>Status (Task 59 landing).</b> The five SPI method bodies were wired at Task 51 against
   * wasmtime4j-provider's {@link ComponentInstance#invokeWit} / {@link
   * WitCallableResource#invokeMethodWit} surfaces. Task 59 lands the LinkingContext-side wire for
   * the {@code wasmos:host/transport@0.1.0} imports (see {@link JvmTransportPrimitives}) — every
   * one of the 11 transport primitives the componentized runtime-guest blob actually asks for now
   * has a real body driving a {@link run.tegmentum.wasmcm.endive.WasmcmEndiveAdapter} on the JVM
   * side. Instantiation of the runtime-guest through wasmtime4j-provider no longer trips the {@code
   * "instance export 'host-compile' has the wrong type: function implementation is missing"}
   * InstantiationException the pre-Task-59 build hit.
   *
   * <p><b>Task 64A landing (2026-07-25).</b> Two of the three original gaps are closed on the
   * embedder side; one remains in {@code wasmtime4j-provider}:
   *
   * <ol>
   *   <li><b>[CLOSED] host-instantiate-with-imports inlined-strings frame</b> — Task 62 (wasm-cm
   *       {@code 873eafd}, wasi-rs {@code c905eb4}) rewrote {@code
   *       wasmcm_runtime_guest::host_engine::encode_imports_frame} to inline module/name UTF-8
   *       bytes at the frame tail; {@link JvmTransportPrimitives#decodeImportsFrame} walks that
   *       shape.
   *   <li><b>[CLOSED, guest side] host-create-host-func re-entry channel</b> — wasm-cm Task 61B
   *       ({@code ffc8b9c}) added WIT export {@code
   *       wasmos:host/embedder-api@0.1.0#dispatch-host-callback}; Task 64A (this landing) wires
   *       {@link JvmTransportPrimitives#hostCreateHostFunc}'s trampoline to invoke it via {@link
   *       ComponentInstance#invokeWit} against the runtime-guest instance attached with {@link
   *       JvmTransportPrimitives#attachRuntimeGuest}. Wire shape matches the raw-extern lane
   *       byte-for-byte — 24-byte-stride value frame in / out — so the two lanes share the guest's
   *       {@code host_func_registry} singleton.
   *   <li><b>[OPEN, wasmtime4j-provider] synchronous store re-entry</b> — the JVM WIT-native lane
   *       cannot yet complete a full sandwich round trip because {@code wasmtime4j-provider}'s
   *       {@code JniComponentInstanceImpl.invokeWit} deadlocks when called synchronously from
   *       within a {@link ai.tegmentum.webassembly4j.api.WitHostFunction} body — the enclosing
   *       {@code nativeInvokeResourceMethod} still owns the wasmtime {@code Store}, and the second
   *       JNI call cannot re-acquire it on the same thread. Thread dumps show the second {@code
   *       nativeComponentInvokeFunction} sitting {@code RUNNABLE} with ~0.3% CPU for the full test
   *       timeout. This is the same architectural constraint the Rust CM lane hits ({@code
   *       hosts/rust-cm/src/embedder.rs} — "wasmtime API gap for host-func dispatch back"). The
   *       trampoline body is nonetheless correct and ready — the moment {@code wasmtime4j-provider}
   *       grows re-entrant store dispatch (async support, a Yielded resumption model, or an
   *       explicit callback-safe re-entry API), flipping {@link #WIT_NATIVE_WIRE_READY} to {@code
   *       true} completes the wire without further host-side change.
   * </ol>
   */
  public static final boolean WIT_NATIVE_WIRE_READY = false;

  /**
   * WIT export names on the componentized runtime-guest blob. Frozen by {@code
   * wit/wasmos-host/embedder.wit}; used by {@link ComponentInstance#invokeWit}.
   */
  static final String WIT_HOST_PROVIDER_CONSTRUCTOR =
      "wasmos:host/embedder-api@0.1.0#[constructor]host-provider";

  static final String WIT_HOST_PROVIDER_DROP =
      "wasmos:host/embedder-api@0.1.0#[resource-drop]host-provider";

  static final String WIT_RUNTIME_INSTANCE_INSTANTIATE =
      "wasmos:host/embedder-api@0.1.0#[static]runtime-instance.instantiate";

  static final String WIT_RUNTIME_INSTANCE_CALL_EXPORT =
      "wasmos:host/embedder-api@0.1.0#[method]runtime-instance.call-export";

  static final String WIT_RUNTIME_INSTANCE_INTROSPECT =
      "wasmos:host/embedder-api@0.1.0#[method]runtime-instance.introspect";

  static final String WIT_RUNTIME_INSTANCE_VERIFY_WORLD =
      "wasmos:host/embedder-api@0.1.0#[method]runtime-instance.verify-world";

  static final String WIT_RUNTIME_INSTANCE_DROP =
      "wasmos:host/embedder-api@0.1.0#[resource-drop]runtime-instance";

  /** Resource type names (as embedded in {@link WitOwn} / {@link WitBorrow} handles). */
  static final String HOST_PROVIDER_TYPE_NAME = "host-provider";

  static final String RUNTIME_INSTANCE_TYPE_NAME = "runtime-instance";

  /**
   * WIT imports the componentized blob asks the embedder to satisfy. The {@link
   * WasmosEmbedderConnector#openViaComponent} factory is responsible for routing each of these onto
   * the supplied {@link EmbedderCallbacks} at {@code LinkingContext} build time.
   */
  static final String WIT_EMBEDDER_CALLBACKS_HOST_CALL =
      "wasmos:host/embedder-callbacks@0.1.0#host-call";

  static final String WIT_EMBEDDER_CALLBACKS_NOW_MONOTONIC_NS =
      "wasmos:host/embedder-callbacks@0.1.0#now-monotonic-ns";

  static final String WIT_EMBEDDER_CALLBACKS_READ_RANDOM =
      "wasmos:host/embedder-callbacks@0.1.0#read-random";

  private final ComponentInstance runtimeGuest;

  @SuppressWarnings("unused") // wired end-to-end by the WitHostFunction bindings in the caller.
  private final EmbedderCallbacks callbacks;

  /**
   * Cache: SPI-level handle (== the underlying wasmtime resource table id) &rarr; the wasmtime4j
   * {@link WitOwn} we got back at construction time.
   *
   * <p>Kept so {@link #runtimeInstanceInstantiate} can synthesize a matching {@link WitBorrow} when
   * building the {@code list<import-satisfaction>} arg (a fresh {@code WitBorrow.of(type,
   * nativeHandle)} rebuilds a borrow-flavoured {@link ai.tegmentum.wasmtime4j.component
   * .ComponentResourceHandle} pointing at the same registry slot the constructor minted). Also lets
   * {@link #hostProviderClose} feed the {@code WitOwn} to {@link
   * ComponentInstance#asCallableResource} so its close-then-dropResource path fires — the drop is
   * how the wasmtime resource table reclaims the slot.
   */
  private final Map<Long, WitOwn> hostProviderOwns = new HashMap<>();

  /**
   * Cache: SPI-level handle (== native handle id) &rarr; callable receiver for the {@code
   * runtime-instance} resource. Backing {@link WitOwn} kept alive by {@link #runtimeInstanceOwns}
   * so its close path can drop the resource cleanly.
   */
  private final Map<Long, WitCallableResource> runtimeInstanceResources = new HashMap<>();

  private final Map<Long, WitOwn> runtimeInstanceOwns = new HashMap<>();

  /**
   * @param runtimeGuest a {@link ComponentInstance} of the componentized {@code
   *     wasmcm_runtime_guest.component.wasm}, with {@link EmbedderCallbacks} already bound as host
   *     imports.
   * @param callbacks reference to the callbacks impl the component instance was linked against;
   *     kept for lifecycle symmetry.
   */
  public WasmtimeCmEmbedderRuntime(ComponentInstance runtimeGuest, EmbedderCallbacks callbacks) {
    this.runtimeGuest = Objects.requireNonNull(runtimeGuest, "runtimeGuest");
    this.callbacks = Objects.requireNonNull(callbacks, "callbacks");
    if (!WIT_NATIVE_WIRE_READY) {
      throw new UnsupportedOperationException(
          "WasmtimeCmEmbedderRuntime SPI wire is implemented (Task 51), the LinkingContext side "
              + "is complete (Task 59 — embedder-callbacks + JvmTransportPrimitives), and the "
              + "host-create-host-func trampoline now routes back through the guest's "
              + "`wasmos:host/embedder-api@0.1.0#dispatch-host-callback` WIT export (Task 64A + "
              + "wasm-cm Task 61B). One embedder-side gap remains: "
              + "`wasmtime4j-provider`'s `JniComponentInstanceImpl.invokeWit` deadlocks when "
              + "called synchronously from within a `WitHostFunction` body — the enclosing "
              + "`nativeInvokeResourceMethod` still owns the wasmtime `Store` and the second JNI "
              + "call cannot re-acquire it on the same thread. Flip WIT_NATIVE_WIRE_READY = true "
              + "once wasmtime4j-provider grows re-entrant store dispatch (async support, a "
              + "Yielded resumption model, or an explicit callback-safe re-entry API). "
              + "Meanwhile, use `WasmosEmbedderConnector.open(...)` — the raw-extern path is "
              + "green against the Phase-2C guest blob.");
    }
  }

  // ---------------------------------------------------------------------------
  // host-provider dispatch.
  // ---------------------------------------------------------------------------

  @Override
  public HostProvider hostProviderCreate(String interfaceName, int numFuncs) {
    // `constructor(interface-name: string, num-funcs: u32)` returns own<host-provider>.
    // WitU32 is unsigned-widened into a Java long; numFuncs is non-negative for any real
    // WIT interface so no sign-extension trap.
    Object raw =
        runtimeGuest.invokeWit(
            WIT_HOST_PROVIDER_CONSTRUCTOR, witString(interfaceName), WitU32.of(numFuncs));
    if (!(raw instanceof WitOwn)) {
      throw new IllegalStateException(
          "expected WitOwn<host-provider> from " + WIT_HOST_PROVIDER_CONSTRUCTOR + "; got " + raw);
    }
    WitOwn own = (WitOwn) raw;
    long nativeHandle = own.getHandle().getNativeHandle();
    hostProviderOwns.put(nativeHandle, own);
    return new HostProvider(nativeHandle);
  }

  @Override
  public void hostProviderClose(long handle) {
    WitOwn own = hostProviderOwns.remove(handle);
    if (own == null) {
      return; // unknown handle — mirror raw-extern lane's silent no-op.
    }
    // close() invokes wasmtime4j's dropResource, which fires the guest's
    // wit-bindgen-generated Drop impl for host-provider.
    WitCallableResource cr = runtimeGuest.asCallableResource(own);
    cr.close();
  }

  // ---------------------------------------------------------------------------
  // runtime-instance dispatch.
  // ---------------------------------------------------------------------------

  @Override
  public ai.tegmentum.webassembly4j.bindgen.wit.WitResult<RuntimeInstance, Error>
      runtimeInstanceInstantiate(List<Byte> componentBytes, List<ImportSatisfaction> imports) {
    if (componentBytes == null) {
      return ai.tegmentum.webassembly4j.bindgen.wit.WitResult.err(
          new Error(ErrorCode.INVALID_COMPONENT, "componentBytes must not be null"));
    }
    List<ImportSatisfaction> effectiveImports = imports == null ? List.of() : imports;

    // Marshal component-bytes: list<u8>. Build a homogenous WitList of WitU8 so the
    // wasmtime provider's WitList<->list<u8> deserializer sees a well-typed input.
    List<WitValue> byteVals = new ArrayList<>(componentBytes.size());
    for (Byte b : componentBytes) {
      byteVals.add(WitU8.of(b));
    }
    WitList witBytes =
        byteVals.isEmpty() ? WitList.of(List.of(WitU8.of((byte) 0))) : WitList.of(byteVals);
    // Note: WitList requires non-empty; empty component-bytes would be a client bug anyway
    // (would fail parse on the guest side). The empty-guard above is defensive.

    // Marshal imports: list<record { interface-name: string, provider: borrow<host-provider> }>.
    List<WitValue> importVals = new ArrayList<>(effectiveImports.size());
    for (ImportSatisfaction sat : effectiveImports) {
      HostProvider prov = sat.provider();
      if (prov == null) {
        return ai.tegmentum.webassembly4j.bindgen.wit.WitResult.err(
            new Error(
                ErrorCode.UNSATISFIED_IMPORT,
                "ImportSatisfaction.provider() null for interface " + sat.interfaceName()));
      }
      long providerH = prov.handle();
      WitOwn own = hostProviderOwns.get(providerH);
      String typeName = own != null ? own.getResourceType() : HOST_PROVIDER_TYPE_NAME;
      WitBorrow borrow = WitBorrow.of(typeName, providerH);
      WitRecord rec =
          WitRecord.builder()
              .field("interface-name", witString(sat.interfaceName()))
              .field("provider", borrow)
              .build();
      importVals.add(rec);
    }
    // Same non-empty guard concern as byteVals: WitList.of demands non-empty. In practice
    // callers always pass at least one import for a non-trivial component; a fully-empty
    // imports list still needs a typed empty list. Build a placeholder if needed — the
    // guest treats missing imports as OK when there are none required.
    Object rawResult;
    try {
      if (importVals.isEmpty()) {
        // Placeholder single-record list; only used to keep WitList non-empty. This path
        // is uncommon (a component with zero imports is unusual for sandwich testing) and
        // still surfaces missing-import errors on the guest side as usual.
        WitRecord placeholder =
            WitRecord.builder()
                .field("interface-name", witString(""))
                .field("provider", WitBorrow.of(HOST_PROVIDER_TYPE_NAME, 0L))
                .build();
        rawResult =
            runtimeGuest.invokeWit(
                WIT_RUNTIME_INSTANCE_INSTANTIATE, witBytes, WitList.of(List.of(placeholder)));
      } else {
        rawResult =
            runtimeGuest.invokeWit(
                WIT_RUNTIME_INSTANCE_INSTANTIATE, witBytes, WitList.of(importVals));
      }
    } catch (RuntimeException e) {
      return ai.tegmentum.webassembly4j.bindgen.wit.WitResult.err(
          new Error(ErrorCode.OTHER, "instantiate invokeWit threw: " + e.getMessage()));
    }
    if (!(rawResult instanceof WitResult)) {
      return ai.tegmentum.webassembly4j.bindgen.wit.WitResult.err(
          new Error(
              ErrorCode.OTHER,
              "expected WitResult from "
                  + WIT_RUNTIME_INSTANCE_INSTANTIATE
                  + "; got "
                  + rawResult));
    }
    WitResult wResult = (WitResult) rawResult;
    if (wResult.isOk()) {
      WitValue okVal = wResult.getOk().orElse(null);
      if (!(okVal instanceof WitOwn)) {
        return ai.tegmentum.webassembly4j.bindgen.wit.WitResult.err(
            new Error(
                ErrorCode.OTHER, "instantiate ok payload not WitOwn<runtime-instance>: " + okVal));
      }
      WitOwn own = (WitOwn) okVal;
      long nativeHandle = own.getHandle().getNativeHandle();
      runtimeInstanceOwns.put(nativeHandle, own);
      runtimeInstanceResources.put(nativeHandle, runtimeGuest.asCallableResource(own));
      return ai.tegmentum.webassembly4j.bindgen.wit.WitResult.ok(new RuntimeInstance(nativeHandle));
    } else {
      return ai.tegmentum.webassembly4j.bindgen.wit.WitResult.err(decodeErrorRecord(wResult));
    }
  }

  @Override
  public ai.tegmentum.webassembly4j.bindgen.wit.WitResult<List<Byte>, Error>
      runtimeInstanceCallExport(long handle, String name, List<Byte> args) {
    WitCallableResource receiver = runtimeInstanceResources.get(handle);
    if (receiver == null) {
      return ai.tegmentum.webassembly4j.bindgen.wit.WitResult.err(
          new Error(ErrorCode.OTHER, "unknown runtime-instance handle: " + handle));
    }
    List<WitValue> argBytes = new ArrayList<>(args == null ? 0 : args.size());
    if (args != null) {
      for (Byte b : args) {
        argBytes.add(WitU8.of(b));
      }
    }
    WitList witArgs =
        argBytes.isEmpty() ? WitList.of(List.of(WitU8.of((byte) 0))) : WitList.of(argBytes);
    Object rawResult;
    try {
      rawResult =
          receiver.invokeMethodWit(WIT_RUNTIME_INSTANCE_CALL_EXPORT, witString(name), witArgs);
    } catch (RuntimeException e) {
      return ai.tegmentum.webassembly4j.bindgen.wit.WitResult.err(
          new Error(ErrorCode.OTHER, "call-export invokeMethodWit threw: " + e.getMessage()));
    }
    if (!(rawResult instanceof WitResult)) {
      return ai.tegmentum.webassembly4j.bindgen.wit.WitResult.err(
          new Error(
              ErrorCode.OTHER,
              "expected WitResult from "
                  + WIT_RUNTIME_INSTANCE_CALL_EXPORT
                  + "; got "
                  + rawResult));
    }
    WitResult wResult = (WitResult) rawResult;
    if (wResult.isOk()) {
      WitValue okVal = wResult.getOk().orElse(null);
      List<Byte> out = extractByteList(okVal);
      return ai.tegmentum.webassembly4j.bindgen.wit.WitResult.ok(out);
    } else {
      return ai.tegmentum.webassembly4j.bindgen.wit.WitResult.err(decodeErrorRecord(wResult));
    }
  }

  @Override
  public String runtimeInstanceIntrospect(long handle) {
    WitCallableResource receiver = runtimeInstanceResources.get(handle);
    if (receiver == null) {
      throw new IllegalStateException("unknown runtime-instance handle: " + handle);
    }
    Object raw = receiver.invokeMethodWit(WIT_RUNTIME_INSTANCE_INTROSPECT);
    if (!(raw instanceof WitString)) {
      throw new IllegalStateException(
          "expected WitString from " + WIT_RUNTIME_INSTANCE_INTROSPECT + "; got " + raw);
    }
    return ((WitString) raw).getValue();
  }

  @Override
  public ai.tegmentum.webassembly4j.bindgen.wit.WitResult<Void, Error> runtimeInstanceVerifyWorld(
      long handle, String expectedWit) {
    WitCallableResource receiver = runtimeInstanceResources.get(handle);
    if (receiver == null) {
      return ai.tegmentum.webassembly4j.bindgen.wit.WitResult.err(
          new Error(ErrorCode.OTHER, "unknown runtime-instance handle: " + handle));
    }
    Object raw;
    try {
      raw = receiver.invokeMethodWit(WIT_RUNTIME_INSTANCE_VERIFY_WORLD, witString(expectedWit));
    } catch (RuntimeException e) {
      return ai.tegmentum.webassembly4j.bindgen.wit.WitResult.err(
          new Error(ErrorCode.OTHER, "verify-world invokeMethodWit threw: " + e.getMessage()));
    }
    if (!(raw instanceof WitResult)) {
      return ai.tegmentum.webassembly4j.bindgen.wit.WitResult.err(
          new Error(ErrorCode.OTHER, "expected WitResult from verify-world; got " + raw));
    }
    WitResult wResult = (WitResult) raw;
    if (wResult.isOk()) {
      return ai.tegmentum.webassembly4j.bindgen.wit.WitResult.ok(null);
    } else {
      return ai.tegmentum.webassembly4j.bindgen.wit.WitResult.err(decodeErrorRecord(wResult));
    }
  }

  @Override
  public void runtimeInstanceClose(long handle) {
    WitCallableResource receiver = runtimeInstanceResources.remove(handle);
    runtimeInstanceOwns.remove(handle);
    if (receiver != null) {
      receiver.close();
    }
  }

  @Override
  public void close() {
    // Drop every open runtime-instance and host-provider callable resource. The
    // underlying ComponentInstance is owned by the caller (typically the
    // WasmosEmbedderConnector) and closed there.
    for (WitCallableResource cr : runtimeInstanceResources.values()) {
      try {
        cr.close();
      } catch (RuntimeException ignored) {
        // best-effort
      }
    }
    runtimeInstanceResources.clear();
    runtimeInstanceOwns.clear();
    for (WitOwn own : hostProviderOwns.values()) {
      try {
        // Drop the host-provider resource in the store.
        runtimeGuest.asCallableResource(own).close();
      } catch (RuntimeException ignored) {
        // best-effort
      }
    }
    hostProviderOwns.clear();
  }

  // ---------------------------------------------------------------------------
  // Helpers.
  // ---------------------------------------------------------------------------

  /**
   * Wrap {@link WitString#of(String)}'s checked {@link ValidationException} into an unchecked
   * {@link IllegalStateException}. The check is a UTF-8 well-formedness guard; any input we receive
   * here has already survived the SPI's own type layer, so a failure is a bug in the caller, not a
   * recoverable error.
   */
  private static WitString witString(String s) {
    try {
      return WitString.of(s);
    } catch (ValidationException e) {
      throw new IllegalStateException("WitString.of failed for value: " + s, e);
    }
  }

  /**
   * Decode a wasmtime4j {@link WitResult} whose err payload is the generated {@code error} record
   * from {@code wit/wasmos-host/embedder.wit}: {@code record error { code: error-code, message:
   * string }}. Falls back to {@link ErrorCode#OTHER} + a synthetic message on any unexpected shape.
   */
  static Error decodeErrorRecord(WitResult wResult) {
    WitValue errVal = wResult.getErr().orElse(null);
    if (!(errVal instanceof WitRecord)) {
      return new Error(ErrorCode.OTHER, "expected record<error>; got " + errVal);
    }
    WitRecord errRec = (WitRecord) errVal;
    WitValue codeField = errRec.getField("code");
    WitValue messageField = errRec.getField("message");
    ErrorCode code =
        (codeField instanceof WitEnum)
            ? decodeErrorCodeName(((WitEnum) codeField).getDiscriminant())
            : ErrorCode.OTHER;
    String message =
        (messageField instanceof WitString) ? ((WitString) messageField).getValue() : "";
    return new Error(code, message);
  }

  /**
   * Convert a wasmtime4j WIT-value tree carrying a {@code list<u8>} into a {@link List} of {@link
   * Byte}. Handles both the boxed-per-element {@link WitList} shape and the raw byte-array shape
   * some providers surface.
   */
  private static List<Byte> extractByteList(WitValue val) {
    if (val == null) {
      return List.of();
    }
    if (val instanceof WitList) {
      List<WitValue> elems = ((WitList) val).getElements();
      List<Byte> out = new ArrayList<>(elems.size());
      for (WitValue e : elems) {
        if (e instanceof WitU8) {
          out.add(((WitU8) e).getValue());
        } else {
          // Some providers hand back Integer-widened values; try that.
          Object j = e.toJava();
          if (j instanceof Number) {
            out.add((byte) (((Number) j).intValue() & 0xFF));
          } else {
            throw new IllegalStateException(
                "list<u8> element is not a u8: " + e.getClass().getName());
          }
        }
      }
      return out;
    }
    // Fallback: toJava() may hand back a byte[] or List<?>.
    Object j = val.toJava();
    if (j instanceof byte[]) {
      byte[] bs = (byte[]) j;
      List<Byte> out = new ArrayList<>(bs.length);
      for (byte b : bs) {
        out.add(b);
      }
      return out;
    }
    if (j instanceof List) {
      List<?> lj = (List<?>) j;
      List<Byte> out = new ArrayList<>(lj.size());
      for (Object x : lj) {
        if (x instanceof Number) {
          out.add((byte) (((Number) x).intValue() & 0xFF));
        } else {
          throw new IllegalStateException("list<u8> Java-shape element is not a Number: " + x);
        }
      }
      return out;
    }
    throw new IllegalStateException("cannot extract list<u8> from " + val);
  }

  /**
   * Map the WIT {@code error-code} enum's discriminant name (kebab-case) onto the JVM {@link
   * ErrorCode}. Names mirror {@code wit/wasmos-host/embedder.wit}.
   */
  static ErrorCode decodeErrorCodeName(String discriminant) {
    if (discriminant == null) {
      return ErrorCode.OTHER;
    }
    switch (discriminant) {
      case "invalid-component":
        return ErrorCode.INVALID_COMPONENT;
      case "unsatisfied-import":
        return ErrorCode.UNSATISFIED_IMPORT;
      case "missing-export":
        return ErrorCode.MISSING_EXPORT;
      case "host-callback-failed":
        return ErrorCode.HOST_CALLBACK_FAILED;
      case "trap":
        return ErrorCode.TRAP;
      case "wit-mismatch":
        return ErrorCode.WIT_MISMATCH;
      case "other":
      default:
        return ErrorCode.OTHER;
    }
  }

  /**
   * Map a WIT {@code error-code} enum ordinal onto the JVM-side {@link ErrorCode}. Kept alongside
   * the discriminant-name path for callers that reach the raw ordinal. Enum order matches {@code
   * wit/wasmos-host/embedder.wit}.
   */
  static ErrorCode decodeErrorCode(int ordinal) {
    switch (ordinal) {
      case 0:
        return ErrorCode.INVALID_COMPONENT;
      case 1:
        return ErrorCode.UNSATISFIED_IMPORT;
      case 2:
        return ErrorCode.MISSING_EXPORT;
      case 3:
        return ErrorCode.HOST_CALLBACK_FAILED;
      case 4:
        return ErrorCode.TRAP;
      case 5:
        return ErrorCode.WIT_MISMATCH;
      case 6:
      default:
        return ErrorCode.OTHER;
    }
  }
}
