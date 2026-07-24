package run.tegmentum.wasip2.endive;

import ai.tegmentum.wasmos.embedder.generated.EmbedderCallbacks;
import ai.tegmentum.wasmos.embedder.generated.EmbedderRuntime;
import ai.tegmentum.wasmos.embedder.generated.EmbedderRuntimeRegistry;
import ai.tegmentum.wasmos.embedder.generated.Error;
import ai.tegmentum.wasmos.embedder.generated.HostProvider;
import ai.tegmentum.wasmos.embedder.generated.ImportSatisfaction;
import ai.tegmentum.wasmos.embedder.generated.RuntimeInstance;
import ai.tegmentum.webassembly4j.api.ComponentInstance;
import ai.tegmentum.webassembly4j.bindgen.wit.WitResult;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Collections;
import java.util.List;
import run.tegmentum.wasmcm.endive.WasmcmRuntimeGuestLoader;

/**
 * Thin bootstrap wrapper around the bindgen-2.0 generated {@code wasmos:host/embedder@0.1.0}
 * surface.
 *
 * <p>Under bindgen 2.0, the generated {@link RuntimeInstance} / {@link HostProvider} classes
 * dispatch every method through {@link EmbedderRuntimeRegistry#runtime()}. This connector's job
 * shrinks to: load the runtime-guest blob, construct a {@link WasmcmEmbedderRuntime} bound to it,
 * install that runtime as the SPI provider, and offer {@code byte[]}-shaped convenience wrappers
 * for callers that don't want to convert to {@code List<Byte>} at every call site.
 *
 * <p>Prior to bindgen 2.0 this class was 392 LOC of hand-written glue that reimplemented, per
 * embedder, everything the generator should have owned: provider registration, instance
 * instantiation, host-call routing, byte-codec conversion, error-code mapping, plus two subclasses
 * of the generated resources whose only job was to override method bodies that threw. All of that
 * is now generated (bodies) or lives in {@link WasmcmEmbedderRuntime} (semantics). The connector
 * itself is a boot shim.
 */
public final class WasmosEmbedderConnector implements AutoCloseable {

  private final EmbedderRuntime runtime;

  private WasmosEmbedderConnector(EmbedderRuntime runtime) {
    this.runtime = runtime;
  }

  // ---------------------------------------------------------------------------
  // Construction.
  // ---------------------------------------------------------------------------

  /**
   * Load the wasm-cm runtime-guest blob from bytes, wire the supplied {@link EmbedderCallbacks},
   * and install the resulting {@link WasmcmEmbedderRuntime} as the process-wide SPI provider.
   *
   * <p>The install is single-slot: opening two connectors in the same JVM overwrites the first
   * one's provider registration. Tests that need multiple guests must close each connector before
   * opening the next.
   */
  public static WasmosEmbedderConnector open(byte[] guestBytes, EmbedderCallbacks callbacks) {
    if (guestBytes == null) {
      throw new IllegalArgumentException("guestBytes must not be null");
    }
    if (callbacks == null) {
      throw new IllegalArgumentException("callbacks must not be null");
    }
    WasmcmEmbedderRuntime rt =
        new WasmcmEmbedderRuntime(new WasmcmRuntimeGuestLoader(guestBytes), callbacks);
    EmbedderRuntimeRegistry.install(rt);
    return new WasmosEmbedderConnector(rt);
  }

  /** Convenience: load the guest blob from a filesystem path. */
  public static WasmosEmbedderConnector open(Path guestWasm, EmbedderCallbacks callbacks)
      throws IOException {
    return open(Files.readAllBytes(guestWasm), callbacks);
  }

  /**
   * ADR-008 WIT-native factory (preparation). Wire the supplied {@link EmbedderCallbacks} through a
   * {@link WasmtimeCmEmbedderRuntime} bound to the componentized {@code
   * wasmcm_runtime_guest.component.wasm} exposed as {@code runtimeGuestComponent} — instead of
   * driving the raw-extern {@link WasmcmRuntimeGuestLoader} the Endive path uses.
   *
   * <p>Task 37 (env-mapping fix) must have landed in wasm-cm before this can be exercised
   * end-to-end: the componentized blob is only producible once {@code wasm-tools component new}
   * succeeds on the runtime-guest. Until then, {@link WasmtimeCmEmbedderRuntime}'s constructor
   * throws {@link UnsupportedOperationException} with a clear diagnostic, so callers fail fast
   * rather than silently mis-behaving.
   *
   * <p>Caller responsibilities before invoking this factory:
   *
   * <ol>
   *   <li>Componentize {@code wasmcm_runtime_guest.wasm} via {@code just
   *       build-runtime-guest-component} (recipe pending Task 37).
   *   <li>Load the componentized blob through a webassembly4j provider with native Component Model
   *       support ({@code wasmtime4j-provider} today — Endive itself does not host CM components
   *       per ADR-005).
   *   <li>Instantiate with a {@code LinkingContext} binding {@code
   *       wasmos:host/embedder-callbacks@0.1.0#host-call}, {@code #now-monotonic-ns}, and {@code
   *       #read-random} onto the supplied {@link EmbedderCallbacks}. Constant WIT paths are exposed
   *       on {@link WasmtimeCmEmbedderRuntime}.
   * </ol>
   *
   * @param runtimeGuestComponent a live {@link ComponentInstance} of the componentized
   *     runtime-guest blob, already wired against {@code callbacks}.
   * @param callbacks the {@link EmbedderCallbacks} instance the linking context bound above.
   */
  public static WasmosEmbedderConnector openViaComponent(
      ComponentInstance runtimeGuestComponent, EmbedderCallbacks callbacks) {
    if (runtimeGuestComponent == null) {
      throw new IllegalArgumentException("runtimeGuestComponent must not be null");
    }
    if (callbacks == null) {
      throw new IllegalArgumentException("callbacks must not be null");
    }
    WasmtimeCmEmbedderRuntime rt = new WasmtimeCmEmbedderRuntime(runtimeGuestComponent, callbacks);
    EmbedderRuntimeRegistry.install(rt);
    return new WasmosEmbedderConnector(rt);
  }

  // ---------------------------------------------------------------------------
  // Convenience wrappers around the generated surface.
  //
  // These exist purely for byte[] ergonomics (callers who already have a
  // byte[] shouldn't pay for a per-call List<Byte> conversion at their call
  // site). The equivalent generated-only path is:
  //
  //     HostProvider p = HostProvider.create("iface", 3);
  //     RuntimeInstance i =
  //         RuntimeInstance.instantiate(bytesToList(componentBytes), imports).unwrap();
  //
  // Callers may use either shape. Both flow through the same SPI dispatch.
  // ---------------------------------------------------------------------------

  /**
   * Register a host provider by delegating to the generated {@link HostProvider#create} factory —
   * which in turn dispatches through the installed runtime SPI. Kept as a convenience so callers
   * don't need to import the generated class directly.
   */
  public HostProvider registerProvider(String interfaceName, int numFuncs) {
    return HostProvider.create(interfaceName, numFuncs);
  }

  /**
   * Parse, validate and instantiate a Component Model binary with the supplied import
   * satisfactions. Convenience wrapper around {@link RuntimeInstance#instantiate} that accepts
   * {@code byte[]} for the component bytes and unwraps the {@link WitResult}, throwing on error.
   */
  public RuntimeInstance instantiate(byte[] componentBytes, List<ImportSatisfaction> imports) {
    if (componentBytes == null) {
      throw new IllegalArgumentException("componentBytes must not be null");
    }
    List<ImportSatisfaction> effectiveImports = imports == null ? Collections.emptyList() : imports;
    WitResult<RuntimeInstance, Error> r =
        RuntimeInstance.instantiate(
            WasmcmEmbedderRuntime.bytesToList(componentBytes), effectiveImports);
    if (r.isErr()) {
      throw new EmbedderInstantiateException(r.unwrapErr(), null);
    }
    return r.unwrap();
  }

  /**
   * WitResult-shaped variant of {@link #instantiate}. Returns the raw generated {@link WitResult}
   * without unwrapping.
   */
  public WitResult<RuntimeInstance, Error> instantiateResult(
      byte[] componentBytes, List<ImportSatisfaction> imports) {
    if (componentBytes == null) {
      throw new IllegalArgumentException("componentBytes must not be null");
    }
    List<ImportSatisfaction> effectiveImports = imports == null ? Collections.emptyList() : imports;
    return RuntimeInstance.instantiate(
        WasmcmEmbedderRuntime.bytesToList(componentBytes), effectiveImports);
  }

  @Override
  public void close() {
    if (runtime instanceof AutoCloseable) {
      try {
        ((AutoCloseable) runtime).close();
      } catch (Exception ignore) {
        // Symmetric with the pre-ADR-008 shape: close() on the raw-extern
        // backend already swallowed since there is no per-runtime state to
        // release. The WIT-native backend delegates to the componentized
        // ComponentInstance whose ownership sits with the caller.
      }
    }
    // Uninstall the process-wide registration so a subsequent connector open()
    // starts clean. Deliberately after runtime.close() so any late-arriving
    // dispatch reaches a live runtime.
    EmbedderRuntimeRegistry.uninstall();
  }

  /** Non-checked exception carrying an {@link Error} record for {@link #instantiate}. */
  public static final class EmbedderInstantiateException extends RuntimeException {
    private static final long serialVersionUID = 1L;

    // The Error record is not Serializable; the exception itself is only ever
    // rethrown across the local call stack, never persisted, so `transient` is
    // both truthful and enough to silence the -Xlint:serial warning.
    private final transient Error error;

    EmbedderInstantiateException(Error error, Throwable cause) {
      super(error.message(), cause);
      this.error = error;
    }

    public Error error() {
      return error;
    }
  }
}
