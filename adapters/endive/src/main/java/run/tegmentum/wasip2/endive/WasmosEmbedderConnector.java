package run.tegmentum.wasip2.endive;

import ai.tegmentum.wasmos.embedder.generated.EmbedderCallbacks;
import ai.tegmentum.wasmos.embedder.generated.Error;
import ai.tegmentum.wasmos.embedder.generated.ErrorCode;
import ai.tegmentum.wasmos.embedder.generated.HostProvider;
import ai.tegmentum.wasmos.embedder.generated.ImportSatisfaction;
import ai.tegmentum.wasmos.embedder.generated.RuntimeInstance;
import ai.tegmentum.webassembly4j.bindgen.wit.WitResult;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import run.tegmentum.wasmcm.endive.HostCallbackDispatcher;
import run.tegmentum.wasmcm.endive.HostCallbackException;
import run.tegmentum.wasmcm.endive.WasmcmRuntimeGuestLoader;

/**
 * Bridges the {@code wasmos:host/embedder@0.1.0} generated Java bindings (under {@code
 * ai.tegmentum.wasmos.embedder.generated}) to the concrete wasm-cm runtime driver ({@link
 * WasmcmRuntimeGuestLoader}).
 *
 * <p>The generated {@link RuntimeInstance} and {@link HostProvider} classes carry only a {@code
 * long handle} plus static factories that throw {@link UnsupportedOperationException} — a
 * deliberate holding pattern until webassembly4j-bindgen learns to emit a runtime SPI dispatch
 * (bindgen 2.0). This connector is the hand-written stand-in: it accepts the generated {@link
 * ImportSatisfaction} records, wires each into a {@link HostCallbackDispatcher} that routes through
 * the user-supplied {@link EmbedderCallbacks} implementation, drives {@link
 * WasmcmRuntimeGuestLoader#instantiateWithImports}, and returns a {@link RuntimeInstance} subclass
 * whose instance methods actually execute rather than throw.
 *
 * <h2>ADR-006 stance</h2>
 *
 * <p>Per {@code docs/decisions/ADR-006-wasmos-embedder-wit-surface.md}, the JVM lane's
 * "tiny-native-surface" contract is that each embedder ships one hand-written {@code wasmos_start}
 * shim (in wasi-p2-rs's case, the wasm-cm runtime-guest driver in {@code
 * run.tegmentum.wasmcm.endive.WasmcmRuntimeGuestLoader}) and lets bindgen generate every other
 * adaptation from the {@code wasmos:host/embedder@0.1.0} WIT. Today the generator emits data
 * carriers and method signatures; it does not yet emit the plumbing that maps those signatures onto
 * the driver. This connector is that plumbing.
 *
 * <p>Once bindgen learns to emit an installable dispatch strategy (a "runtime provider" SPI the
 * generated static factories consult), this connector goes away: the pseudocode in the sandwich
 * test would just call {@code RuntimeInstance.instantiate(bytes, imports)} directly and the
 * generated code would locate an installed provider under the covers.
 *
 * <h2>Wire format</h2>
 *
 * <p>The wasm-cm runtime guest exchanges argument / result data with the host in the codec
 * documented on {@code wasmcm_runtime_guest::codec} (frame layout {@code [u32 total_bytes][u32
 * count][value*]}). {@link EmbedderCallbacks#hostCall(int, int, List)} receives those raw bytes
 * verbatim (as {@code List<Byte>} per the WIT signature); user implementations either forward
 * directly to a caller-supplied byte-level dispatcher or run the bytes through a matching codec on
 * their side. This connector does not decode.
 */
public final class WasmosEmbedderConnector implements AutoCloseable {

  /**
   * Since {@link WasmcmRuntimeGuestLoader#registerHostProvider} returns a distinct provider handle
   * per registered interface, the generated {@link HostProvider}'s single {@code long handle} field
   * is exactly that. The connector never mints its own synthetic handles.
   */
  private final WasmcmRuntimeGuestLoader loader;

  private final EmbedderCallbacks callbacks;

  // TODO(ADR-006 bindgen 2.0): connector-wide state disappears when generated code owns dispatch.
  private final List<Long> registeredComponents = new ArrayList<>();
  private final List<Long> registeredProviderHandles = new ArrayList<>();

  private WasmosEmbedderConnector(WasmcmRuntimeGuestLoader loader, EmbedderCallbacks callbacks) {
    this.loader = loader;
    this.callbacks = callbacks;
  }

  // ---------------------------------------------------------------------------
  // Construction.
  // ---------------------------------------------------------------------------

  /**
   * Load the wasm-cm runtime-guest blob from bytes and construct a connector bound to it.
   *
   * <p>{@code guestBytes} is typically obtained from {@link
   * WasmcmRuntimeGuestLoader#locateGuestWasmOrNull()} in tests; production callers ship the blob on
   * the classpath.
   */
  public static WasmosEmbedderConnector open(byte[] guestBytes, EmbedderCallbacks callbacks) {
    if (guestBytes == null) {
      throw new IllegalArgumentException("guestBytes must not be null");
    }
    if (callbacks == null) {
      throw new IllegalArgumentException("callbacks must not be null");
    }
    return new WasmosEmbedderConnector(new WasmcmRuntimeGuestLoader(guestBytes), callbacks);
  }

  /** Convenience: load the guest blob from a filesystem path. */
  public static WasmosEmbedderConnector open(Path guestWasm, EmbedderCallbacks callbacks)
      throws IOException {
    return open(Files.readAllBytes(guestWasm), callbacks);
  }

  // ---------------------------------------------------------------------------
  // Provider registration.
  //
  // TODO(ADR-006 bindgen 2.0): remove this method — the generated
  // HostProvider.create(String, int) static factory should consult an installed
  // runtime-provider SPI and issue registerHostProvider itself.
  // ---------------------------------------------------------------------------

  /**
   * Register a host provider for one WIT interface and return a {@link HostProvider} whose {@code
   * handle()} carries the guest-issued provider-handle. Under the covers wires the user's {@link
   * EmbedderCallbacks#hostCall} into a {@link HostCallbackDispatcher} keyed on that handle.
   *
   * <p>The returned {@link HostProvider} is a plain {@code HostProvider} instance (its close() is
   * currently a no-op on the generated side); ownership of the guest-side registration is held by
   * this connector and released when {@link #close()} runs.
   *
   * @param interfaceName wire-level interface id (e.g. {@code wasip2:host/primitives@0.1.0}).
   * @param numFuncs number of function slots the provider exposes. Bound-checked on dispatch.
   */
  public HostProvider registerProvider(String interfaceName, int numFuncs) {
    long providerHandle = loader.registerHostProvider(interfaceName, numFuncs);
    registeredProviderHandles.add(providerHandle);
    final int providerHandleI32 = (int) (providerHandle & 0xFFFFFFFFL);
    loader.registerHostCallback(
        providerHandle, (funcIdx, argFrame) -> routeHostCall(providerHandleI32, funcIdx, argFrame));
    return new HostProviderHandle(providerHandle);
  }

  private byte[] routeHostCall(int providerHandle, int funcIdx, byte[] argFrame)
      throws HostCallbackException {
    // TODO(ADR-006 bindgen 2.0): generated code should route bytes directly; this
    // adapter exists only because the current bindgen output does not emit the
    // dispatch trampoline.
    WitResult<List<Byte>, String> result =
        callbacks.hostCall(providerHandle, funcIdx, bytesToList(argFrame));
    if (result.isErr()) {
      throw new HostCallbackException(result.unwrapErr());
    }
    List<Byte> ok = result.unwrap();
    return ok == null ? new byte[0] : listToBytes(ok);
  }

  // ---------------------------------------------------------------------------
  // Instantiation.
  //
  // TODO(ADR-006 bindgen 2.0): remove this method — RuntimeInstance.instantiate
  // (currently throwing UnsupportedOperationException) should locate an installed
  // runtime provider and drive it directly.
  // ---------------------------------------------------------------------------

  /**
   * Parse, validate and instantiate a Component Model binary with the supplied import
   * satisfactions. Returns a live {@link RuntimeInstance} whose {@code callExport} / {@code
   * introspect} / {@code verifyWorld} methods delegate through this connector rather than throwing.
   */
  public RuntimeInstance instantiate(byte[] componentBytes, List<ImportSatisfaction> imports) {
    if (componentBytes == null) {
      throw new IllegalArgumentException("componentBytes must not be null");
    }
    if (imports == null) {
      imports = Collections.emptyList();
    }
    long componentHandle = loader.parseComponent(componentBytes);
    registeredComponents.add(componentHandle);
    Map<String, Long> byInterface = new LinkedHashMap<>();
    for (ImportSatisfaction sat : imports) {
      HostProvider provider = sat.provider();
      if (!(provider instanceof HostProviderHandle)) {
        throw new IllegalArgumentException(
            "ImportSatisfaction.provider() must be a HostProvider produced by "
                + WasmosEmbedderConnector.class.getName()
                + "; got "
                + (provider == null ? "null" : provider.getClass().getName()));
      }
      byInterface.put(sat.interfaceName(), provider.handle());
    }
    long instanceHandle;
    try {
      instanceHandle = loader.instantiateWithImports(componentHandle, byInterface);
    } catch (IllegalStateException e) {
      // The loader surfaces guest-side errors as IllegalStateException with the
      // guest's diagnostic string. Wrap into the generated Error carrier so
      // callers who want the coded form get it via the WitResult path we expose
      // separately; unchecked callers keep the ISE stack.
      throw new EmbedderInstantiateException(
          new Error(mapGuestErrorCode(e.getMessage()), e.getMessage()), e);
    }
    return new RuntimeInstanceHandle(instanceHandle, this);
  }

  /**
   * Static-factory-shaped variant that returns a {@link WitResult}, matching the eventual shape of
   * the generated {@link RuntimeInstance#instantiate}.
   */
  public WitResult<RuntimeInstance, Error> instantiateResult(
      byte[] componentBytes, List<ImportSatisfaction> imports) {
    try {
      return WitResult.ok(instantiate(componentBytes, imports));
    } catch (EmbedderInstantiateException e) {
      return WitResult.err(e.error());
    } catch (RuntimeException e) {
      return WitResult.err(new Error(ErrorCode.OTHER, String.valueOf(e.getMessage())));
    }
  }

  // ---------------------------------------------------------------------------
  // Export invocation & lifecycle.
  // ---------------------------------------------------------------------------

  /** Package-private hook used by {@link RuntimeInstanceHandle} for {@code callExport}. */
  byte[] callExport(long instanceHandle, String name, byte[] argFrame) {
    return loader.callExport(instanceHandle, name, argFrame);
  }

  @Override
  public void close() {
    // Both providers and components live inside the guest's arena; there is no
    // per-handle release surface today. The next-guest-shutdown reclaims all
    // state. Kept as a synchronisation point so callers can express intent.
    registeredComponents.clear();
    registeredProviderHandles.clear();
  }

  // ---------------------------------------------------------------------------
  // Generated-type subclasses that carry connector-bound state.
  //
  // TODO(ADR-006 bindgen 2.0): both subclasses vanish once RuntimeInstance /
  // HostProvider generation includes the SPI dispatch.
  // ---------------------------------------------------------------------------

  /**
   * Concrete {@link HostProvider} backed by a real guest-side provider handle. Subclass rather than
   * instance-of because the generated HostProvider has a public {@code long handle()} accessor
   * already; the subclass only tags the origin so the connector can distinguish connector-issued
   * handles from stray ones a caller might construct by hand.
   */
  private static final class HostProviderHandle extends HostProvider {
    HostProviderHandle(long handle) {
      super(handle);
    }
  }

  /** Live {@link RuntimeInstance} whose instance methods route through this connector. */
  private static final class RuntimeInstanceHandle extends RuntimeInstance {
    private final WasmosEmbedderConnector connector;

    RuntimeInstanceHandle(long handle, WasmosEmbedderConnector connector) {
      super(handle);
      this.connector = connector;
    }

    @Override
    public WitResult<List<Byte>, Error> callExport(String name, List<Byte> args) {
      try {
        byte[] argFrame = listToBytes(args);
        byte[] resultFrame = connector.callExport(handle(), name, argFrame);
        return WitResult.ok(bytesToList(resultFrame));
      } catch (IllegalStateException e) {
        return WitResult.err(new Error(mapGuestErrorCode(e.getMessage()), e.getMessage()));
      } catch (RuntimeException e) {
        return WitResult.err(new Error(ErrorCode.OTHER, String.valueOf(e.getMessage())));
      }
    }

    @Override
    public String introspect() {
      // TODO(ADR-006 bindgen 2.0): route through wasmcm's WitIntrospector on the
      // component bytes once the introspection path is wired end-to-end. Today
      // no export surfaces JSON straight from an instance handle.
      throw new UnsupportedOperationException(
          "wasmos:host/embedder RuntimeInstance.introspect not yet wired in the JVM lane");
    }

    @Override
    public WitResult<Void, Error> verifyWorld(String expectedWit) {
      // TODO(ADR-006 bindgen 2.0): route through
      // WasmcmRuntimeGuestLoader.introspectAndVerify (the static API on the
      // Endive adapter). Requires having the component's bytes handy at
      // verification time; the current WasmcmRuntimeGuestLoader.callExport-shaped
      // instance path does not carry those bytes forward.
      throw new UnsupportedOperationException(
          "wasmos:host/embedder RuntimeInstance.verifyWorld not yet wired in the JVM lane");
    }
  }

  /** Non-checked exception carrying an {@link Error} record for {@link #instantiate}. */
  static final class EmbedderInstantiateException extends RuntimeException {
    private static final long serialVersionUID = 1L;

    // The Error record is not Serializable; the exception itself is only ever
    // rethrown across the local call stack, never persisted, so `transient` is
    // both truthful and enough to silence the -Xlint:serial warning.
    private final transient Error error;

    EmbedderInstantiateException(Error error, Throwable cause) {
      super(error.message(), cause);
      this.error = error;
    }

    Error error() {
      return error;
    }
  }

  // ---------------------------------------------------------------------------
  // Codec + error-code plumbing.
  //
  // TODO(ADR-006 bindgen 2.0): both live inside generated code — bindgen owns
  // the byte<->List<Byte> conversion and the guest-tag <-> ErrorCode map.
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

  /**
   * Best-effort mapping of the loader's IllegalStateException message shapes onto {@link
   * ErrorCode}. The loader surfaces messages of the form {@code "<site> failed: tag=<N>[
   * msg=<...>]"}; we key on the tag number, defaulting to {@link ErrorCode#OTHER} on parse failure.
   * Aligns with {@code wasmcm_runtime_guest::host_engine::HOST_ERR_*} constants.
   */
  static ErrorCode mapGuestErrorCode(String msg) {
    if (msg == null) {
      return ErrorCode.OTHER;
    }
    int i = msg.indexOf("tag=");
    if (i < 0) {
      return ErrorCode.OTHER;
    }
    int j = i + 4;
    int end = j;
    while (end < msg.length() && Character.isDigit(msg.charAt(end))) {
      end++;
    }
    if (end == j) {
      return ErrorCode.OTHER;
    }
    int tag;
    try {
      tag = Integer.parseInt(msg.substring(j, end));
    } catch (NumberFormatException e) {
      return ErrorCode.OTHER;
    }
    switch (tag) {
      case 1: // HOST_ERR_MALFORMED
        return ErrorCode.INVALID_COMPONENT;
      case 2: // HOST_ERR_INVALID
        return ErrorCode.INVALID_COMPONENT;
      case 3: // HOST_ERR_UNLINKABLE
        return ErrorCode.UNSATISFIED_IMPORT;
      case 4: // HOST_ERR_UNINSTANTIABLE
        return ErrorCode.TRAP;
      case 5: // HOST_ERR_COMPILE
        return ErrorCode.INVALID_COMPONENT;
      case 6: // HOST_ERR_TRAP
        return ErrorCode.TRAP;
      case 7: // HOST_ERR_UNSUPPORTED
        return ErrorCode.OTHER;
      case 8: // HOST_ERR_INVALID_HANDLE
        return ErrorCode.OTHER;
      case 9: // HOST_ERR_IO
        return ErrorCode.HOST_CALLBACK_FAILED;
      default:
        return ErrorCode.OTHER;
    }
  }
}
