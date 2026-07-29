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

  /**
   * Holdout-3.5 memory-mode setter (wasm-cm@9c2d606: {@code
   * feat(runtime-guest): wire Holdout-3.5 memory-mode via host-provider.attach-memory}).
   *
   * <p>Routes to the raw-extern export {@code wasmcm_host_provider_attach_memory} on the
   * runtime-guest wasm. The guest folds the {@code (memory, realloc, string-encoding)}
   * triple onto the provider entry's {@code HostCallbackMemory} slot; both
   * {@code wasmcm_instantiate_with_imports_v2} sites then propagate it into
   * {@code ImportedInstance::HostCallback.memory} so
   * {@code wasmcm_runtime::synthesize_canon_lower_func} finds a memory context when its
   * opts-derived slot is {@code None}. Backwards-compat: providers that never call this
   * keep working exactly as before ({@code memory: None} on the guest side).
   *
   * <p>Passes {@code out_err_ptr = 0} to opt out of the guest's diagnostic-writeback slot;
   * failure surfaces as {@code IllegalStateException} keyed on the guest's return code
   * (0 = failure, 1 = success). A caller that needs the diagnostic tag can read the guest
   * memory directly through the loader after allocating an error slot themselves.
   */
  @Override
  public void hostProviderAttachMemory(
      long handle, ai.tegmentum.wasmos.embedder.generated.HostProviderMemory mem) {
    if (mem == null) {
      throw new IllegalArgumentException("mem must not be null");
    }
    int stringEncodingTag;
    ai.tegmentum.wasmos.embedder.generated.StringEncoding se = mem.stringEncoding();
    if (se instanceof ai.tegmentum.wasmos.embedder.generated.StringEncoding.Utf8) {
      stringEncodingTag = 0;
    } else if (se instanceof ai.tegmentum.wasmos.embedder.generated.StringEncoding.Utf16) {
      stringEncodingTag = 1;
    } else if (se instanceof ai.tegmentum.wasmos.embedder.generated.StringEncoding.Latin1OrUtf16) {
      stringEncodingTag = 2;
    } else {
      throw new IllegalArgumentException(
          "unknown SPI StringEncoding implementation: "
              + (se == null ? "null" : se.getClass().getName()));
    }
    run.endive.runtime.ExportFunction attach;
    try {
      attach = loader.guest().exports().function("wasmcm_host_provider_attach_memory");
    } catch (RuntimeException e) {
      // Blob predates Holdout-3.5 (wasm-cm@9c2d606). Surface a clean diagnostic instead
      // of a raw NoSuchElement; downstream tests use this to detect stale blobs.
      throw new IllegalStateException(
          "wasmcm_host_provider_attach_memory export not found on runtime-guest -- "
              + "this blob predates wasm-cm@9c2d606 (Holdout-3.5 memory-mode landing). "
              + "Rebuild the runtime-guest via `cd wasm-cm && just build-runtime-guest`.",
          e);
    }
    long[] r =
        attach.apply(
            handle & 0xFFFF_FFFFL,
            mem.memory(),
            mem.realloc(),
            (long) stringEncodingTag,
            0L /* out_err_ptr — opt out of diagnostic writeback */);
    if (r[0] == 0L) {
      throw new IllegalStateException(
          "wasmcm_host_provider_attach_memory returned 0 for provider handle "
              + handle
              + " (mem="
              + mem
              + ") -- unknown provider handle or string-encoding tag out of range");
    }
  }

  /**
   * Convenience: attach a memory-mode context to an existing {@link HostProvider} using the
   * wasi-rs-facing {@link run.tegmentum.wasip2.endive.HostProviderMemory} POJO. Equivalent to
   * calling {@link HostProvider#attachMemory} with the SPI-shape derived from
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
    // Delegates to the per-instance `wasmcm_instance_introspect` guest
    // export the runtime-guest publishes as of the `bindgen 2.x`
    // follow-on. The Rust side reuses the same `Arc<Component>` it
    // stashed at instantiate time and pipes the JSON through
    // `wasmcm_tools_core::component_json::emit_json` — byte-identical
    // to `wasmcm inspect --wit --format=json` on the native CLI.
    try {
      return loader.instanceIntrospect(handle);
    } catch (RuntimeException e) {
      // Wrap for symmetry with the other dispatch methods here: the
      // WIT surface has no `result<string, error>` return, so the
      // established convention (see the class-level Javadoc) is to
      // let a runtime exception propagate.
      throw e;
    }
  }

  @Override
  public WitResult<Void, Error> runtimeInstanceVerifyWorld(long handle, String expectedWit) {
    // Delegates to `wasmcm_instance_verify_world`, which routes through
    // `wasmcm_tools_core::validate_against::compare_world` — the same
    // subtype walker `wasmcm validate --against` uses natively. A
    // structural mismatch returns a non-null diagnostic; we surface it
    // as `error-code::wit-mismatch` per the WIT declaration. Any other
    // guest-side failure (unknown handle, unparseable WIT) surfaces
    // as an IllegalStateException we map back onto the error record.
    try {
      String diagnostic = loader.instanceVerifyWorld(handle, expectedWit);
      if (diagnostic == null) {
        return WitResult.ok(null);
      }
      return WitResult.err(new Error(ErrorCode.WIT_MISMATCH, diagnostic));
    } catch (IllegalStateException e) {
      return WitResult.err(new Error(mapGuestErrorCode(e.getMessage()), e.getMessage()));
    } catch (RuntimeException e) {
      return WitResult.err(new Error(ErrorCode.OTHER, String.valueOf(e.getMessage())));
    }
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
