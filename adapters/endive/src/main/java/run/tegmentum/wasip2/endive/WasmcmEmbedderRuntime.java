package run.tegmentum.wasip2.endive;

import ai.tegmentum.wasmos.embedder.generated.EmbedderCallbacks;
import ai.tegmentum.wasmos.embedder.generated.EmbedderRuntime;
import ai.tegmentum.wasmos.embedder.generated.Error;
import ai.tegmentum.wasmos.embedder.generated.ErrorCode;
import ai.tegmentum.wasmos.embedder.generated.HostProvider;
import ai.tegmentum.wasmos.embedder.generated.ImportSatisfaction;
import ai.tegmentum.wasmos.embedder.generated.RuntimeInstance;
import ai.tegmentum.webassembly4j.bindgen.wit.WitResult;
import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import run.tegmentum.wasmcm.endive.HostCallbackException;
import run.tegmentum.wasmcm.endive.WasmcmRuntimeGuestLoader;

/**
 * JVM-lane implementation of the bindgen-2.0 {@link EmbedderRuntime} SPI. Maps every {@code
 * wasmos:host/embedder@0.1.0} resource dispatch onto {@link WasmcmRuntimeGuestLoader} — wasm-cm's
 * Endive-backed driver for {@code wasmcm_runtime_guest.wasm}.
 *
 * <p>This is the "one implementation per embedder" leg of ADR-006: every future runtime method
 * added to the WIT world lands here as one method, and the generated bindings automatically
 * dispatch to it. The generator owns the wiring; this class owns the semantics.
 */
public final class WasmcmEmbedderRuntime implements EmbedderRuntime, AutoCloseable {

  private final WasmcmRuntimeGuestLoader loader;
  private final EmbedderCallbacks callbacks;

  public WasmcmEmbedderRuntime(WasmcmRuntimeGuestLoader loader, EmbedderCallbacks callbacks) {
    this.loader = Objects.requireNonNull(loader, "loader");
    this.callbacks = Objects.requireNonNull(callbacks, "callbacks");
  }

  // ---------------------------------------------------------------------------
  // host-provider dispatch.
  // ---------------------------------------------------------------------------

  @Override
  public HostProvider hostProviderCreate(String interfaceName, int numFuncs) {
    long providerHandle = loader.registerHostProvider(interfaceName, numFuncs);
    final int providerHandleI32 = (int) (providerHandle & 0xFFFFFFFFL);
    loader.registerHostCallback(
        providerHandle, (funcIdx, argFrame) -> routeHostCall(providerHandleI32, funcIdx, argFrame));
    return new HostProvider(providerHandle);
  }

  @Override
  public void hostProviderClose(long handle) {
    // The wasm-cm runtime guest holds registered-provider state in an arena
    // that is reclaimed at guest shutdown; there is no per-handle release
    // surface today. Kept as a no-op so `try (var p = HostProvider.create(...))`
    // stays a legal shape for callers.
  }

  private byte[] routeHostCall(int providerHandle, int funcIdx, byte[] argFrame)
      throws HostCallbackException {
    WitResult<List<Byte>, String> result =
        callbacks.hostCall(providerHandle, funcIdx, bytesToList(argFrame));
    if (result.isErr()) {
      throw new HostCallbackException(result.unwrapErr());
    }
    List<Byte> ok = result.unwrap();
    return ok == null ? new byte[0] : listToBytes(ok);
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
    if (imports == null) {
      imports = Collections.emptyList();
    }
    try {
      long componentHandle = loader.parseComponent(listToBytes(componentBytes));
      Map<String, Long> byInterface = new LinkedHashMap<>();
      for (ImportSatisfaction sat : imports) {
        HostProvider provider = sat.provider();
        if (provider == null) {
          return WitResult.err(
              new Error(
                  ErrorCode.UNSATISFIED_IMPORT,
                  "ImportSatisfaction.provider() null for interface " + sat.interfaceName()));
        }
        byInterface.put(sat.interfaceName(), provider.handle());
      }
      long instanceHandle = loader.instantiateWithImports(componentHandle, byInterface);
      return WitResult.ok(new RuntimeInstance(instanceHandle));
    } catch (IllegalStateException e) {
      return WitResult.err(new Error(mapGuestErrorCode(e.getMessage()), e.getMessage()));
    } catch (RuntimeException e) {
      return WitResult.err(new Error(ErrorCode.OTHER, String.valueOf(e.getMessage())));
    }
  }

  @Override
  public WitResult<List<Byte>, Error> runtimeInstanceCallExport(
      long handle, String name, List<Byte> args) {
    try {
      byte[] result = loader.callExport(handle, name, listToBytes(args));
      return WitResult.ok(bytesToList(result));
    } catch (IllegalStateException e) {
      return WitResult.err(new Error(mapGuestErrorCode(e.getMessage()), e.getMessage()));
    } catch (RuntimeException e) {
      return WitResult.err(new Error(ErrorCode.OTHER, String.valueOf(e.getMessage())));
    }
  }

  @Override
  public String runtimeInstanceIntrospect(long handle) {
    // TODO(bindgen 2.x): the bindgen-2.0 dispatch reaches this method
    // cleanly, but WasmcmRuntimeGuestLoader has no per-instance export
    // that hands back a JSON WIT dump. Wiring this requires either
    // stashing the component bytes on the RuntimeInstance handle and
    // shelling out to `wasmcm inspect --wit --format=json`, or (better)
    // adding a runtime-guest export whose Rust body walks the instance's
    // component-info table and emits the JSON. Marker deliberately left
    // in place until one of those lands — the failure mode is a loud
    // exception, not silent truncation.
    throw new UnsupportedOperationException(
        "wasmos:host/embedder RuntimeInstance.introspect: bindgen 2.0 dispatches through the "
            + "SPI cleanly, but WasmcmRuntimeGuestLoader does not yet expose an introspection "
            + "export addressable from an instance handle. Follow-on work tracked as "
            + "TODO(bindgen 2.x) in WasmcmEmbedderRuntime.");
  }

  @Override
  public WitResult<Void, Error> runtimeInstanceVerifyWorld(long handle, String expectedWit) {
    // TODO(bindgen 2.x): same shape as runtimeInstanceIntrospect above.
    // WasmcmRuntimeGuestLoader.introspectAndVerify is a static path that
    // takes component bytes, not an instance handle; wiring per-instance
    // verify requires the same "carry bytes through instance" or "guest-
    // side verify export" change described above.
    return WitResult.err(
        new Error(
            ErrorCode.OTHER,
            "wasmos:host/embedder RuntimeInstance.verifyWorld: bindgen 2.0 dispatches through "
                + "the SPI cleanly, but the JVM-lane provider has no per-instance verify path yet"));
  }

  @Override
  public void runtimeInstanceClose(long handle) {
    // Guest reclaims all instance state at shutdown; no per-handle release
    // surface today. Kept as a no-op so the generated try-with-resources
    // shape stays legal.
  }

  @Override
  public void close() {
    // Placeholder for future teardown (currently no per-runtime state to
    // release). Kept so callers can pattern the connector's own close()
    // through here.
  }

  // ---------------------------------------------------------------------------
  // Codec + error-code plumbing. (Was in WasmosEmbedderConnector under
  // bindgen 1.x; moved into the SPI impl in bindgen 2.0 because the
  // generator now owns everything above it.)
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
