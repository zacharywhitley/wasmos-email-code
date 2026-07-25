package run.tegmentum.wasip2.endive;

import ai.tegmentum.wasmos.embedder.generated.EmbedderCallbacks;
import ai.tegmentum.wasmos.embedder.generated.EmbedderRuntime;
import ai.tegmentum.wasmos.embedder.generated.Error;
import ai.tegmentum.wasmos.embedder.generated.ErrorCode;
import ai.tegmentum.wasmos.embedder.generated.HostProvider;
import ai.tegmentum.wasmos.embedder.generated.ImportSatisfaction;
import ai.tegmentum.wasmos.embedder.generated.RuntimeInstance;
import ai.tegmentum.webassembly4j.api.ComponentInstance;
import ai.tegmentum.webassembly4j.bindgen.wit.WitResult;
import java.util.List;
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
 * <h2>Prerequisites</h2>
 *
 * <ul>
 *   <li><b>Task 37 (env-mapping fix) must have landed in wasm-cm.</b> Without it, {@code wasm-tools
 *       component new} fails on the runtime-guest with "failed to resolve import
 *       env::host_memory_write" — the {@code env.host_*} core-engine primitives need an adapter
 *       that turns them into WIT imports (or that maps them onto the componentized shape's own core
 *       module). The componentized blob this backend loads only exists once that fix has shipped
 *       and {@code just build-runtime-guest-component} has emitted {@code
 *       dist/wasmcm_runtime_guest.component.wasm}.
 *   <li>The runtime-guest's WIT resource method bodies must be wired end-to-end. Per {@code
 *       crates/wasmcm-runtime-guest/src/wit_bindings.rs} at the ADR-008 scaffold landing, only
 *       {@code HostProviderImpl::new} is wired; {@code RuntimeInstance::instantiate} / {@code
 *       .call-export} / {@code .introspect} / {@code .verify-world} return {@code TODO(ADR-008
 *       follow-on)} coded errors. Task 37 closes that gap.
 *   <li>A {@link ComponentInstance} loaded from the componentized blob via a webassembly4j provider
 *       with native Component Model support (e.g. {@code wasmtime4j-provider} — Endive itself
 *       cannot host a CM component today, per ADR-005 §Endive provider fidelity). The instantiation
 *       must have wired {@link EmbedderCallbacks} against the WIT-imported {@code
 *       wasmos:host/embedder-callbacks@0.1.0} interface: {@code #host-call(u32,u32,list<u8>) ->
 *       result<list<u8>,string>}, {@code #now-monotonic-ns() -> u64}, and {@code #read-random(u32)
 *       -> list<u8>}.
 * </ul>
 *
 * <h2>WIT wire shape (target of the migration)</h2>
 *
 * <p>Every SPI method maps to a single {@link ComponentInstance#invokeWit} call against a fixed
 * export name. Resources (return / borrow) round-trip as wasmtime4j {@code WitOwn} / {@code
 * WitBorrow} handles the provider surfaces; this class caches them behind opaque {@code long}
 * handles the SPI carriers ({@link HostProvider}, {@link RuntimeInstance}) already speak:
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
 * <h2>Preparation-landing status</h2>
 *
 * <p>Task 37 has not landed at the time of this class' introduction; the componentized blob is
 * therefore not yet producible and end-to-end verification against it is impossible. The class
 * ships as a <b>scaffold</b>: the WIT export names are frozen (they are stable properties of {@code
 * wit/wasmos-host/embedder.wit}), the SPI dispatch skeleton is in place, and every method carries a
 * specific TODO naming what the WIT-native wire looks like once Task 37 clears. Instantiating the
 * class throws {@link UnsupportedOperationException} until the actual wire lands and {@link
 * #WIT_NATIVE_WIRE_READY} flips.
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
   * end-to-end. Kept as a compile-time constant so a future landing that turns the wire on can
   * delete the guard in one edit (and so downstream code that programmatically checks readiness has
   * one source of truth).
   *
   * <p>Left {@code false} through ADR-010 Phase 2C: the raw-extern JVM lane has been migrated to
   * bind {@code wasmos:host/transport@0.1.0} directly (see {@code
   * adapters/endive/.../WasmcmRuntimeGuestLoader.java}), but the WIT-native path additionally
   * requires a wasmtime4j-provider runtime hook-up plus typed WitValue marshalling for the {@code
   * ImportSatisfaction} record and {@code Error} variant — a standalone task tracked separately
   * from the transport-shape migration.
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

  @SuppressWarnings("unused") // wired end-to-end by the follow-on landing.
  private final EmbedderCallbacks callbacks;

  /**
   * @param runtimeGuest a {@link ComponentInstance} of the componentized {@code
   *     wasmcm_runtime_guest.component.wasm}, with {@link EmbedderCallbacks} already bound as host
   *     imports.
   * @param callbacks reference to the callbacks impl the component instance was linked against;
   *     kept for lifecycle symmetry.
   * @throws UnsupportedOperationException while {@link #WIT_NATIVE_WIRE_READY} is {@code false}
   *     (i.e. before Task 37 lands). Construction is refused up front so callers get a clear signal
   *     — no silent partial behaviour.
   */
  public WasmtimeCmEmbedderRuntime(ComponentInstance runtimeGuest, EmbedderCallbacks callbacks) {
    this.runtimeGuest = Objects.requireNonNull(runtimeGuest, "runtimeGuest");
    this.callbacks = Objects.requireNonNull(callbacks, "callbacks");
    if (!WIT_NATIVE_WIRE_READY) {
      throw new UnsupportedOperationException(
          "ADR-010 Phase 2 landed the CM-native transport shape; the runtime-guest "
              + "componentizes cleanly and the raw-extern JVM lane migrated to "
              + "bind `wasmos:host/transport@0.1.0` via wit-bindgen (Phase 2C, "
              + "sibling Task). Remaining before this WIT-native SPI backend can "
              + "flip WIT_NATIVE_WIRE_READY: (1) load "
              + "wasmcm_runtime_guest.component.wasm through wasmtime4j-provider's "
              + "ComponentModel surface (needs wasmtime4j on the runtime classpath, "
              + "currently declared <optional>true</optional> in adapters/endive/pom.xml); "
              + "(2) DefaultLinkingContext.Builder.addWitHostFunction bindings for "
              + "the three wasmos:host/embedder-callbacks@0.1.0 imports; (3) SPI "
              + "method bodies below invoking ComponentInstance.invokeWit / "
              + "asCallableResource with typed WitValue marshalling for the "
              + "ImportSatisfaction record and Error variant. Meanwhile, use "
              + "WasmosEmbedderConnector.open(...) — the raw-extern path is green "
              + "against the Phase-2A blob.");
    }
  }

  // ---------------------------------------------------------------------------
  // host-provider dispatch.
  // ---------------------------------------------------------------------------

  /**
   * TODO(Task 37 follow-on): invoke {@link #WIT_HOST_PROVIDER_CONSTRUCTOR} via {@code
   * runtimeGuest.invokeWit(WIT_HOST_PROVIDER_CONSTRUCTOR, WitString.of(interfaceName),
   * WitU32.of(numFuncs))}. The result is a {@code WitOwn<host-provider>} whose handle is a wasmtime
   * resource id; unpack via {@code runtimeGuest.asCallableResource(result)} and mint a matching
   * {@link HostProvider} whose {@code handle()} carries the resource id so {@link
   * #hostProviderClose} can drop it later.
   */
  @Override
  public HostProvider hostProviderCreate(String interfaceName, int numFuncs) {
    throw unwiredMethod("hostProviderCreate", WIT_HOST_PROVIDER_CONSTRUCTOR);
  }

  /**
   * TODO(Task 37 follow-on): drop the underlying wasmtime resource by invoking {@link
   * #WIT_HOST_PROVIDER_DROP} against the handle {@link #hostProviderCreate} stashed. No-op if the
   * handle is unknown (matches {@link WasmcmEmbedderRuntime}'s current semantics).
   */
  @Override
  public void hostProviderClose(long handle) {
    // Preparation landing: no-op. Once wired, close the cached
    // WitCallableResource associated with `handle`.
  }

  // ---------------------------------------------------------------------------
  // runtime-instance dispatch.
  // ---------------------------------------------------------------------------

  /**
   * TODO(Task 37 follow-on): invoke {@link #WIT_RUNTIME_INSTANCE_INSTANTIATE}. Marshalling: {@code
   * component-bytes} passes as a {@code WitList<WitU8>} (or a native {@code byte[]} the provider
   * coerces); {@code imports} passes as a {@code WitList<WitRecord>} of {@code (interface-name:
   * string, provider: borrow<host-provider>)}. The {@code borrow} references the cached {@code
   * WitCallableResource} for each {@link ImportSatisfaction}'s {@link HostProvider}. Return type is
   * {@code result<runtime-instance, error>} — unpack the {@code WitResult} to either a {@link
   * RuntimeInstance} (wrapping a cached wasmtime resource id) or an {@link Error} record (map
   * through {@link #decodeErrorCode}).
   */
  @Override
  public WitResult<RuntimeInstance, Error> runtimeInstanceInstantiate(
      List<Byte> componentBytes, List<ImportSatisfaction> imports) {
    throw unwiredMethod("runtimeInstanceInstantiate", WIT_RUNTIME_INSTANCE_INSTANTIATE);
  }

  /**
   * TODO(Task 37 follow-on): invoke {@link #WIT_RUNTIME_INSTANCE_CALL_EXPORT} as a method call on
   * the {@code runtime-instance} resource identified by {@code handle}. Marshalling: {@code name}
   * as {@code WitString}, {@code args} as {@code WitList<WitU8>}. Return type is {@code
   * result<list<u8>, error>}. Route through {@code ComponentInstance.asCallableResource(...)
   * .invokeMethodWit(...)}.
   */
  @Override
  public WitResult<List<Byte>, Error> runtimeInstanceCallExport(
      long handle, String name, List<Byte> args) {
    throw unwiredMethod("runtimeInstanceCallExport", WIT_RUNTIME_INSTANCE_CALL_EXPORT);
  }

  /**
   * TODO(Task 37 follow-on): invoke {@link #WIT_RUNTIME_INSTANCE_INTROSPECT}. The WIT return is a
   * bare {@code string}; the returned JSON is byte-identical to {@code wasmcm inspect --wit
   * --format=json}.
   */
  @Override
  public String runtimeInstanceIntrospect(long handle) {
    throw unwiredMethod("runtimeInstanceIntrospect", WIT_RUNTIME_INSTANCE_INTROSPECT);
  }

  /**
   * TODO(Task 37 follow-on): invoke {@link #WIT_RUNTIME_INSTANCE_VERIFY_WORLD}. The WIT return is
   * {@code result<_, error>} — an empty ok maps to {@link WitResult#ok}{@code (null)}, an error
   * surfaces with {@link ErrorCode#WIT_MISMATCH} carrying the diagnostic message.
   */
  @Override
  public WitResult<Void, Error> runtimeInstanceVerifyWorld(long handle, String expectedWit) {
    throw unwiredMethod("runtimeInstanceVerifyWorld", WIT_RUNTIME_INSTANCE_VERIFY_WORLD);
  }

  /**
   * TODO(Task 37 follow-on): drop the cached wasmtime resource associated with {@code handle} by
   * invoking {@link #WIT_RUNTIME_INSTANCE_DROP}. No-op on unknown handles.
   */
  @Override
  public void runtimeInstanceClose(long handle) {
    // Preparation landing: no-op.
  }

  @Override
  public void close() {
    // Preparation landing: no per-runtime state to release. The follow-on
    // landing closes the cached WitCallableResource entries; the underlying
    // ComponentInstance is owned by the caller (typically the
    // WasmosEmbedderConnector) and closed there. Kept as a no-op so the
    // AutoCloseable contract is satisfied at both scaffold and wired
    // stages.
  }

  // ---------------------------------------------------------------------------
  // Helpers reused by the follow-on wire.
  // ---------------------------------------------------------------------------

  /**
   * Map a WIT {@code error-code} enum ordinal onto the JVM-side {@link ErrorCode}. Kept co-located
   * with the SPI methods so the follow-on landing has one place to look. Enum order matches {@code
   * wit/wasmos-host/embedder.wit}:
   *
   * <pre>
   *   0 = invalid-component     -> INVALID_COMPONENT
   *   1 = unsatisfied-import    -> UNSATISFIED_IMPORT
   *   2 = missing-export        -> MISSING_EXPORT
   *   3 = host-callback-failed  -> HOST_CALLBACK_FAILED
   *   4 = trap                  -> TRAP
   *   5 = wit-mismatch          -> WIT_MISMATCH
   *   6 = other                 -> OTHER
   * </pre>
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

  private static UnsupportedOperationException unwiredMethod(String spiMethod, String witExport) {
    return new UnsupportedOperationException(
        "ADR-008 WIT-native backend: "
            + spiMethod
            + " is scaffold-only until Task 37 (env-mapping fix in "
            + "~/git/wasm-cm/crates/wasmcm-runtime-guest/) lands. The wire this "
            + "method will take invokes ComponentInstance.invokeWit(\""
            + witExport
            + "\", ...) — see the method Javadoc for marshalling. Meanwhile, use "
            + "the raw-extern backend via WasmosEmbedderConnector.open(...).");
  }
}
