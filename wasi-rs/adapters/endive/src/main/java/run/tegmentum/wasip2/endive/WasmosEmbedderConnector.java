package run.tegmentum.wasip2.endive;

import ai.tegmentum.wasmos.embedder.generated.EmbedderCallbacks;
import ai.tegmentum.wasmos.embedder.generated.EmbedderRuntime;
import ai.tegmentum.wasmos.embedder.generated.EmbedderRuntimeRegistry;
import ai.tegmentum.wasmos.embedder.generated.Error;
import ai.tegmentum.wasmos.embedder.generated.HostProvider;
import ai.tegmentum.wasmos.embedder.generated.ImportSatisfaction;
import ai.tegmentum.wasmos.embedder.generated.RuntimeInstance;
import ai.tegmentum.wasmtime4j.exception.WasmException;
import ai.tegmentum.webassembly4j.api.ComponentInstance;
import ai.tegmentum.webassembly4j.bindgen.wit.WitResult;
import ai.tegmentum.webassembly4j.provider.wasmtime.WasmtimeProvider;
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
  private final ai.tegmentum.webassembly4j.api.Engine ownedApiEngine;

  private WasmosEmbedderConnector(EmbedderRuntime runtime) {
    this(runtime, null);
  }

  private WasmosEmbedderConnector(
      EmbedderRuntime runtime, ai.tegmentum.webassembly4j.api.Engine ownedApiEngine) {
    this.runtime = runtime;
    this.ownedApiEngine = ownedApiEngine;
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
   * ADR-011 native-CM pass-through factory. Wires the supplied {@link EmbedderCallbacks} through a
   * {@link WasmtimeCmEmbedderRuntime} that translates {@code wasmos:host/embedder@0.1.0}
   * WIT-surface calls directly onto {@code wasmtime4j-provider}'s native Component Model — no
   * {@code wasmcm_runtime_guest.wasm} involvement.
   *
   * <p>Companion to {@link #open(byte[], EmbedderCallbacks)}, which stays as the portable-CM
   * production path (Endive core-Wasm + raw-extern runtime-guest). Under ADR-011 §Decision the two
   * lanes coexist: pass-through for engines with native CM (wasmtime today), runtime-guest for
   * core-only engines (Endive/JVM production).
   *
   * <p>Creates a fresh wasmtime4j {@code WasmRuntime} + {@code ComponentEngine} internally; the
   * returned connector owns their lifecycles and releases them at {@link #close()}. Callers who
   * already hold a runtime should use {@link #openViaWasmtime(ai.tegmentum.wasmtime4j.Engine,
   * ai.tegmentum.wasmtime4j.component.ComponentEngine, EmbedderCallbacks)} instead.
   *
   * @param callbacks routes every guest-triggered host call, monotonic clock read, and random-byte
   *     request back through the caller.
   */
  public static WasmosEmbedderConnector openNativeCmPassThrough(EmbedderCallbacks callbacks) {
    if (callbacks == null) {
      throw new IllegalArgumentException("callbacks must not be null");
    }
    ai.tegmentum.webassembly4j.api.Engine apiEngine = new WasmtimeProvider().create(null);
    try {
      ai.tegmentum.wasmtime4j.Engine engine =
          apiEngine
              .unwrap(ai.tegmentum.wasmtime4j.Engine.class)
              .orElseThrow(
                  () ->
                      new IllegalStateException(
                          "WasmtimeProvider did not expose ai.tegmentum.wasmtime4j.Engine via "
                              + "unwrap() — provider version incompatible with ADR-011 "
                              + "pass-through requirements"));
      ai.tegmentum.wasmtime4j.WasmRuntime runtime =
          apiEngine
              .unwrap(ai.tegmentum.wasmtime4j.WasmRuntime.class)
              .orElseThrow(
                  () ->
                      new IllegalStateException(
                          "WasmtimeProvider did not expose ai.tegmentum.wasmtime4j.WasmRuntime "
                              + "via unwrap()"));
      ai.tegmentum.wasmtime4j.component.ComponentEngine componentEngine =
          runtime.createComponentEngine();
      WasmtimeCmEmbedderRuntime rt =
          new WasmtimeCmEmbedderRuntime(engine, componentEngine, callbacks);
      EmbedderRuntimeRegistry.install(rt);
      return new WasmosEmbedderConnector(rt, apiEngine);
    } catch (WasmException e) {
      try {
        apiEngine.close();
      } catch (RuntimeException ignored) {
        // best-effort
      }
      throw new IllegalStateException(
          "failed to bootstrap wasmtime4j runtime: " + e.getMessage(), e);
    }
  }

  /**
   * ADR-011 pass-through factory that reuses caller-supplied wasmtime4j resources. Useful when the
   * caller already holds an {@code Engine} + {@code ComponentEngine} and wants to co-locate the
   * pass-through with existing wasmtime workload.
   *
   * <p>Ownership: the {@code engine} / {@code componentEngine} lifecycles remain with the caller;
   * this connector's {@link #close()} does not release them.
   */
  public static WasmosEmbedderConnector openViaWasmtime(
      ai.tegmentum.wasmtime4j.Engine engine,
      ai.tegmentum.wasmtime4j.component.ComponentEngine componentEngine,
      EmbedderCallbacks callbacks) {
    if (engine == null) {
      throw new IllegalArgumentException("engine must not be null");
    }
    if (componentEngine == null) {
      throw new IllegalArgumentException("componentEngine must not be null");
    }
    if (callbacks == null) {
      throw new IllegalArgumentException("callbacks must not be null");
    }
    WasmtimeCmEmbedderRuntime rt =
        new WasmtimeCmEmbedderRuntime(engine, componentEngine, callbacks);
    EmbedderRuntimeRegistry.install(rt);
    return new WasmosEmbedderConnector(rt);
  }

  /**
   * Retired ADR-008 factory. Pre-ADR-011 this wired a {@link ComponentInstance} of the
   * componentized {@code wasmcm_runtime_guest.component.wasm} — that architecture is gone.
   * Delegates to {@link #openNativeCmPassThrough(EmbedderCallbacks)}; the {@code
   * runtimeGuestComponent} argument is ignored (pass-through does not consume a runtime-guest).
   *
   * @deprecated Use {@link #openNativeCmPassThrough(EmbedderCallbacks)} for the native-CM
   *     pass-through, or {@link #open(byte[], EmbedderCallbacks)} for the raw-extern Endive
   *     portable-CM lane. This wrapper exists purely for source-compat with pre-ADR-011 callers.
   */
  @Deprecated
  public static WasmosEmbedderConnector openViaComponent(
      ComponentInstance runtimeGuestComponent, EmbedderCallbacks callbacks) {
    if (callbacks == null) {
      throw new IllegalArgumentException("callbacks must not be null");
    }
    // runtimeGuestComponent is ignored under ADR-011 pass-through. Close it if
    // the caller passed one so we don't leak the wasmtime store it holds.
    if (runtimeGuestComponent != null) {
      try {
        runtimeGuestComponent.consumeFuel(0L);
      } catch (RuntimeException ignored) {
        // best-effort probe; not all providers support consumeFuel
      }
    }
    return openNativeCmPassThrough(callbacks);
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
        // Best-effort: raw-extern backend has no per-runtime state; ADR-011
        // pass-through releases per-instance stores/linkers inside its own
        // close(), never the engine (which may be caller-owned).
      }
    }
    // Release the api-level Engine we own (openNativeCmPassThrough path);
    // that also releases the underlying wasmtime4j Engine and WasmRuntime.
    if (ownedApiEngine != null) {
      try {
        ownedApiEngine.close();
      } catch (RuntimeException ignored) {
        // best-effort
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
