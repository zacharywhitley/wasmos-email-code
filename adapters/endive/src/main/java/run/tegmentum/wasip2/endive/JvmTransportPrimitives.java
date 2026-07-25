package run.tegmentum.wasip2.endive;

import ai.tegmentum.wasmtime4j.component.ComponentVal;
import ai.tegmentum.wasmtime4j.component.ComponentValFactory;
import ai.tegmentum.wasmtime4j.wit.WitEnum;
import ai.tegmentum.wasmtime4j.wit.WitList;
import ai.tegmentum.wasmtime4j.wit.WitRecord;
import ai.tegmentum.wasmtime4j.wit.WitResult;
import ai.tegmentum.wasmtime4j.wit.WitString;
import ai.tegmentum.wasmtime4j.wit.WitU64;
import ai.tegmentum.wasmtime4j.wit.WitU8;
import ai.tegmentum.wasmtime4j.wit.WitValue;
import ai.tegmentum.webassembly4j.api.ComponentInstance;
import ai.tegmentum.webassembly4j.api.DefaultLinkingContext;
import ai.tegmentum.webassembly4j.api.WitHostFunction;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Optional;
import run.endive.runtime.ExportFunction;
import run.tegmentum.wasmcm.endive.Error;
import run.tegmentum.wasmcm.endive.ExternBinding;
import run.tegmentum.wasmcm.endive.ExternImport;
import run.tegmentum.wasmcm.endive.ExternalType;
import run.tegmentum.wasmcm.endive.FuncHandle;
import run.tegmentum.wasmcm.endive.FuncType;
import run.tegmentum.wasmcm.endive.Handle;
import run.tegmentum.wasmcm.endive.HostEngine;
import run.tegmentum.wasmcm.endive.ImportKey;
import run.tegmentum.wasmcm.endive.InstanceHandle;
import run.tegmentum.wasmcm.endive.MemoryHandle;
import run.tegmentum.wasmcm.endive.MemoryType;
import run.tegmentum.wasmcm.endive.ModuleHandle;
import run.tegmentum.wasmcm.endive.TableType;
import run.tegmentum.wasmcm.endive.TrapCode;
import run.tegmentum.wasmcm.endive.ValType;
import run.tegmentum.wasmcm.endive.Value;
import run.tegmentum.wasmcm.endive.WasmcmEndiveAdapter;

/**
 * Task 59 JVM-side implementation of the {@code wasmos:host/transport@0.1.0} WIT interface imported
 * by the componentized {@code wasmcm_runtime_guest.component.wasm} blob.
 *
 * <p>Sibling to {@code WasmcmRuntimeGuestLoader}'s raw-extern handler block in wasm-cm's
 * adapters/endive: same {@link WasmcmEndiveAdapter} backing store, same wire encodings for imports
 * frames / value frames / module-import descriptors, but the caller side of each primitive is a
 * {@link WitHostFunction} taking a typed {@link ComponentVal} arg tree from the wasmtime4j provider
 * instead of raw {@code (ptr, len)} pairs pulled out of guest linear memory. Each primitive maps
 * 1:1 to the raw-extern lane's {@code witHost*} sibling — the dispatch, error tagging, and
 * handle-id encoding are load-bearing on both sides.
 *
 * <h2>Coverage — 11 primitives</h2>
 *
 * <p>The current componentized runtime-guest blob dead-code-strips down to 11 transport primitives
 * (mirrored by the raw-extern lane's {@code buildTransportImportHandlers} count). ADR-010 Phase 2A
 * declared 40+ CM-native primitives in the WIT surface; wit-bindgen keeps the ones the guest's
 * release build actually calls. Everything the sandwich workload exercises (compile → instantiate →
 * export lookup → call → memory read/write → module introspection) is inside those 11 — the
 * remaining ~30 stay unbound (wit-bindgen never emits a matching import for a dead-code-stripped
 * WIT function, so wasmtime never asks for one).
 *
 * <h2>host-create-host-func re-entry (Task 64A / wasm-cm Task 61B)</h2>
 *
 * <p>{@link #hostCreateHostFunc} mints a synthetic {@link ExportFunction} trampoline whose body
 * routes back into the componentized runtime-guest through the WIT-level export {@code
 * wasmos:host/embedder-api@0.1.0#dispatch-host-callback} — the wire wasm-cm Task 61B added (commit
 * {@code ffc8b9c}) as the WIT-native counterpart to the raw-extern lane's inner-core-module {@code
 * wasmcm_dispatch_host_func} export. Sibling to what {@code
 * WasmcmRuntimeGuestLoader#buildHostFuncTrampoline} does on the raw-extern lane, except the
 * trampoline body invokes {@link ComponentInstance#invokeWit} against the cached componentized
 * runtime-guest instance (set via {@link #attachRuntimeGuest}) instead of writing bytes into shared
 * guest linear memory.
 *
 * <p>Wire parity: the {@code args-frame} / {@code result-frame} value-frame layout ({@code u32
 * count | { u32 tag, u32 pad, u64 lo, u64 hi } * count}, 24-byte stride) is identical to the
 * raw-extern lane so the two wires share the same {@code host_func_registry} singleton on the guest
 * side and observably interchange for embedders that interleave them. See {@code
 * wasmcm-runtime-guest::wit_bindings::dispatch_host_callback} for the guest-side codec.
 *
 * <p>The caller MUST invoke {@link #attachRuntimeGuest} after {@code component.instantiate(...)}
 * returns the runtime-guest {@link ComponentInstance} and before dispatching any workload that
 * flows through {@code host-create-host-func}; the trampoline traps at invocation time with a
 * diagnostic if the runtime-guest reference is still {@code null} (typical embedder mistake:
 * calling into a sandwich workload before the WIT-native wire is fully attached).
 *
 * <p><b>Known wasmtime4j re-entry gap</b> — with {@code wasmtime4j-provider 47.0.2-1.5.1} the
 * trampoline's inner {@link ComponentInstance#invokeWit} deadlocks when it fires from within an
 * enclosing {@link WitHostFunction} body (the enclosing {@code nativeInvokeResourceMethod} still
 * owns the wasmtime {@code Store}; the JNI layer does not permit re-acquiring it on the same
 * thread). This is the reason {@link WasmtimeCmEmbedderRuntime#WIT_NATIVE_WIRE_READY} is still
 * {@code false}: the wire is complete on the guest side (Task 61B) and on the JVM side (this Task
 * 64A landing), but the embedder JNI layer needs re-entrant store dispatch before the JVM
 * WIT-native sandwich turns green. Callers that hit the deadlock should stay on the raw-extern lane
 * ({@code WasmosEmbedderConnector.open}).
 */
public final class JvmTransportPrimitives {

  /** Fully-qualified WIT interface id — used to build the per-function import paths. */
  public static final String WIT_INTERFACE = "wasmos:host/transport@0.1.0";

  /**
   * WIT export path for the componentized runtime-guest's re-entry channel for host-func
   * trampolines. Mirrors the raw-extern lane's inner-core-module {@code wasmcm_dispatch_host_func}
   * export; shape parity is guaranteed by wasm-cm Task 61B (commit {@code ffc8b9c}).
   */
  public static final String WIT_DISPATCH_HOST_CALLBACK =
      "wasmos:host/embedder-api@0.1.0#dispatch-host-callback";

  // ---------------------------------------------------------------------------
  // Wire constants — MUST match wasmcm_runtime_guest::host_imports::HOST_* /
  // wasm-cm's WasmcmRuntimeGuestLoader wire constants.
  // ---------------------------------------------------------------------------

  private static final int HOST_ERR_MALFORMED = 1;
  private static final int HOST_ERR_INVALID = 2;
  private static final int HOST_ERR_UNLINKABLE = 3;
  private static final int HOST_ERR_UNINSTANTIABLE = 4;
  private static final int HOST_ERR_COMPILE = 5;
  private static final int HOST_ERR_TRAP = 6;
  private static final int HOST_ERR_UNSUPPORTED = 7;
  private static final int HOST_ERR_INVALID_HANDLE = 8;
  private static final int HOST_ERR_IO = 9;

  // ExternBinding kinds — mirror wasmcm_runtime_guest::host_imports::HOST_EBK_*.
  private static final int HOST_EBK_CORE_FUNC = 1;
  private static final int HOST_EBK_MEMORY = 2;
  private static final int HOST_EBK_TABLE = 3;
  private static final int HOST_EBK_GLOBAL = 4;

  // ExternType kinds — mirror wasmcm_runtime_guest::host_imports::HOST_ETK_*.
  private static final int HOST_ETK_FUNC = 1;
  private static final int HOST_ETK_MEMORY = 2;
  private static final int HOST_ETK_TABLE = 3;
  private static final int HOST_ETK_GLOBAL = 4;

  // Value-type tags — mirror wasmcm_runtime_guest::host_imports::HOST_VT_*.
  private static final int HOST_VT_I32 = 0;
  private static final int HOST_VT_I64 = 1;
  private static final int HOST_VT_F32 = 2;
  private static final int HOST_VT_F64 = 3;
  private static final int HOST_VT_V128 = 4;
  private static final int HOST_VT_FUNCREF = 5;
  private static final int HOST_VT_EXTERNREF = 6;

  private final WasmcmEndiveAdapter adapter;
  private final ComponentValFactory f = ComponentValFactory.INSTANCE;

  // Raw-u64 ↔ typed-handle mirroring (matches WasmcmRuntimeGuestLoader's *ByRaw maps).
  private final Map<Long, ModuleHandle> modulesByRaw = new HashMap<>();
  private final Map<Long, InstanceHandle> instancesByRaw = new HashMap<>();
  private final Map<Long, FuncHandle> funcsByRaw = new HashMap<>();
  private final Map<Long, MemoryHandle> memoriesByRaw = new HashMap<>();

  /**
   * Componentized runtime-guest {@link ComponentInstance} attached post-instantiation. Load-bearing
   * for {@link #hostCreateHostFunc}'s trampoline body — see {@link #attachRuntimeGuest}. Nullable;
   * the trampoline traps with a clean diagnostic if the caller forgot to attach.
   *
   * <p>Volatile so the trampoline sees the reference the moment {@link #attachRuntimeGuest}
   * publishes it, even under embedders that dispatch imports on a worker thread. In practice
   * wasmtime4j is single-threaded per store and the sandwich test drives everything on the test
   * thread; the qualifier is defensive.
   */
  private volatile ComponentInstance runtimeGuest;

  public JvmTransportPrimitives(WasmcmEndiveAdapter adapter) {
    this.adapter = Objects.requireNonNull(adapter, "adapter");
  }

  /** Convenience: register a fresh JvmTransportPrimitives + adapter pair. */
  public JvmTransportPrimitives() {
    this(new WasmcmEndiveAdapter());
  }

  /** Access the backing adapter — useful for host-side introspection in tests. */
  public HostEngine adapter() {
    return adapter;
  }

  /**
   * Attach the componentized runtime-guest {@link ComponentInstance} that owns the WIT {@code
   * dispatch-host-callback} export. Load-bearing for {@link #hostCreateHostFunc}'s trampoline body:
   * without an attached instance the trampoline traps with a diagnostic naming the missing wire.
   *
   * <p>Call this after {@code component.instantiate(linkingContext)} returns and before dispatching
   * any workload that flows through {@code host-create-host-func}. Idempotent replaces are
   * permitted (the second attach wins) so callers driving multi-guest test rigs stay simple; the
   * sandwich path attaches exactly once.
   *
   * @param runtimeGuest a live {@link ComponentInstance} of the componentized runtime-guest blob,
   *     already wired against the embedder's {@code embedder-callbacks} imports plus this transport
   *     instance's own {@code transport} imports.
   */
  public void attachRuntimeGuest(ComponentInstance runtimeGuest) {
    this.runtimeGuest = Objects.requireNonNull(runtimeGuest, "runtimeGuest");
  }

  // ---------------------------------------------------------------------------
  // Registration.
  // ---------------------------------------------------------------------------

  /**
   * Register all 11 transport primitives on {@code builder} under their {@code
   * wasmos:host/transport@0.1.0#<name>} WIT paths. Idempotent; call exactly once per
   * LinkingContext.
   */
  public DefaultLinkingContext.Builder bindOn(DefaultLinkingContext.Builder builder) {
    builder.addWitHostFunction(WIT_INTERFACE + "#host-compile", this::hostCompile);
    builder.addWitHostFunction(WIT_INTERFACE + "#host-instantiate", this::hostInstantiate);
    builder.addWitHostFunction(
        WIT_INTERFACE + "#host-instantiate-with-imports", this::hostInstantiateWithImports);
    builder.addWitHostFunction(
        WIT_INTERFACE + "#host-instance-export-func", this::hostInstanceExportFunc);
    builder.addWitHostFunction(
        WIT_INTERFACE + "#host-instance-export-memory", this::hostInstanceExportMemory);
    builder.addWitHostFunction(WIT_INTERFACE + "#host-call", this::hostCall);
    builder.addWitHostFunction(WIT_INTERFACE + "#host-create-host-func", this::hostCreateHostFunc);
    builder.addWitHostFunction(WIT_INTERFACE + "#host-memory-read", this::hostMemoryRead);
    builder.addWitHostFunction(WIT_INTERFACE + "#host-memory-write", this::hostMemoryWrite);
    builder.addWitHostFunction(
        WIT_INTERFACE + "#host-module-imports-count", this::hostModuleImportsCount);
    builder.addWitHostFunction(WIT_INTERFACE + "#host-module-import-at", this::hostModuleImportAt);
    return builder;
  }

  // ---------------------------------------------------------------------------
  // Primitives.
  // ---------------------------------------------------------------------------

  /** {@code host-compile: func(bytes: list<u8>) -> result<module-handle, error>} */
  Object[] hostCompile(Object[] args) {
    byte[] bytes = asByteArray(args[0]);
    try {
      ModuleHandle mh = adapter.compile(bytes);
      long raw = handleToRaw(mh.handle());
      modulesByRaw.put(raw, mh);
      return new Object[] {f.createOk(f.createU64(raw))};
    } catch (Error.Thrown e) {
      return new Object[] {f.createErr(encodeError(e.error()))};
    }
  }

  /** {@code host-instantiate: func(module-handle: u64) -> result<instance-handle, error>} */
  Object[] hostInstantiate(Object[] args) {
    long mhRaw = ((ComponentVal) args[0]).asU64();
    ModuleHandle mh = modulesByRaw.get(mhRaw);
    if (mh == null) {
      return new Object[] {f.createErr(invalidHandleError("host-instantiate"))};
    }
    try {
      InstanceHandle ih = adapter.instantiate(mh, Collections.emptyList());
      long raw = handleToRaw(ih.handle());
      instancesByRaw.put(raw, ih);
      return new Object[] {f.createOk(f.createU64(raw))};
    } catch (Error.Thrown e) {
      return new Object[] {f.createErr(encodeError(e.error()))};
    }
  }

  /**
   * {@code host-instantiate-with-imports: func(module-handle: u64, imports-frame: list<u8>) ->
   * result<instance-handle, error>}
   */
  Object[] hostInstantiateWithImports(Object[] args) {
    long mhRaw = ((ComponentVal) args[0]).asU64();
    byte[] frame = asByteArray(args[1]);
    ModuleHandle mh = modulesByRaw.get(mhRaw);
    if (mh == null) {
      return new Object[] {f.createErr(invalidHandleError("host-instantiate-with-imports"))};
    }
    List<ExternImport> imports;
    try {
      imports = decodeImportsFrame(frame);
    } catch (IllegalStateException e) {
      return new Object[] {f.createErr(makeErrorRecord(HOST_ERR_INVALID, e.getMessage(), 0))};
    }
    try {
      InstanceHandle ih = adapter.instantiate(mh, imports);
      long raw = handleToRaw(ih.handle());
      instancesByRaw.put(raw, ih);
      return new Object[] {f.createOk(f.createU64(raw))};
    } catch (Error.Thrown e) {
      return new Object[] {f.createErr(encodeError(e.error()))};
    }
  }

  /**
   * {@code host-instance-export-func: func(instance-handle: u64, name: string) ->
   * result<func-handle, error>}
   */
  Object[] hostInstanceExportFunc(Object[] args) {
    long ihRaw = ((ComponentVal) args[0]).asU64();
    String name = ((ComponentVal) args[1]).asString();
    InstanceHandle ih = instancesByRaw.get(ihRaw);
    if (ih == null) {
      return new Object[] {f.createErr(invalidHandleError("host-instance-export-func"))};
    }
    try {
      Optional<FuncHandle> fh = adapter.instanceExportFunc(ih, name);
      long raw = 0L;
      if (fh.isPresent()) {
        raw = handleToRaw(fh.get().handle());
        funcsByRaw.put(raw, fh.get());
      }
      return new Object[] {f.createOk(f.createU64(raw))};
    } catch (Error.Thrown e) {
      return new Object[] {f.createErr(encodeError(e.error()))};
    }
  }

  /**
   * {@code host-instance-export-memory: func(instance-handle: u64, name: string) ->
   * result<memory-handle, error>}
   */
  Object[] hostInstanceExportMemory(Object[] args) {
    long ihRaw = ((ComponentVal) args[0]).asU64();
    String name = ((ComponentVal) args[1]).asString();
    InstanceHandle ih = instancesByRaw.get(ihRaw);
    if (ih == null) {
      return new Object[] {f.createErr(invalidHandleError("host-instance-export-memory"))};
    }
    try {
      Optional<MemoryHandle> mh = adapter.instanceExportMemory(ih, name);
      long raw = 0L;
      if (mh.isPresent()) {
        raw = handleToRaw(mh.get().handle());
        memoriesByRaw.put(raw, mh.get());
      }
      return new Object[] {f.createOk(f.createU64(raw))};
    } catch (Error.Thrown e) {
      return new Object[] {f.createErr(encodeError(e.error()))};
    }
  }

  /** {@code host-call: func(func-handle: u64, args-frame: list<u8>) -> result<list<u8>, error>} */
  Object[] hostCall(Object[] args) {
    long fhRaw = ((ComponentVal) args[0]).asU64();
    byte[] argFrame = asByteArray(args[1]);
    FuncHandle fh = funcsByRaw.get(fhRaw);
    if (fh == null) {
      return new Object[] {f.createErr(invalidHandleError("host-call"))};
    }
    List<Value> callArgs = decodeValueFrame(argFrame);
    try {
      List<Value> results = adapter.call(fh, callArgs);
      byte[] resultFrame = encodeValueFrame(results);
      return new Object[] {f.createOk(f.createListU8(resultFrame))};
    } catch (Error.Thrown e) {
      return new Object[] {f.createErr(encodeError(e.error()))};
    }
  }

  /**
   * {@code host-create-host-func: func(callback-id: u64, ty: list<u8>) -> result<func-handle,
   * error>}
   *
   * <p>Trampoline body routes back into the componentized runtime-guest through the WIT-level
   * {@code dispatch-host-callback} export (see {@link #WIT_DISPATCH_HOST_CALLBACK}). The {@link
   * ComponentInstance} the trampoline invokes must have been attached via {@link
   * #attachRuntimeGuest}; without it the trampoline traps at invocation time.
   */
  Object[] hostCreateHostFunc(Object[] args) {
    long callbackId = ((ComponentVal) args[0]).asU64();
    byte[] tyBytes = asByteArray(args[1]);
    FuncType type;
    try {
      type = decodeFuncType(tyBytes);
    } catch (RuntimeException e) {
      return new Object[] {
        f.createErr(
            makeErrorRecord(
                HOST_ERR_INVALID,
                "host-create-host-func: malformed type descriptor: " + e.getMessage(),
                0))
      };
    }
    ExportFunction trampoline = buildHostFuncTrampoline(callbackId, type);
    try {
      FuncHandle fh = adapter.createHostFunc(type, trampoline);
      long raw = handleToRaw(fh.handle());
      funcsByRaw.put(raw, fh);
      return new Object[] {f.createOk(f.createU64(raw))};
    } catch (Error.Thrown e) {
      return new Object[] {f.createErr(encodeError(e.error()))};
    }
  }

  /**
   * {@code host-memory-read: func(memory-handle: u64, offset: u64, length: u64) -> result<list<u8>,
   * error>}
   */
  Object[] hostMemoryRead(Object[] args) {
    long mhRaw = ((ComponentVal) args[0]).asU64();
    long offset = ((ComponentVal) args[1]).asU64();
    long length = ((ComponentVal) args[2]).asU64();
    MemoryHandle mh = memoriesByRaw.get(mhRaw);
    if (mh == null) {
      return new Object[] {f.createErr(invalidHandleError("host-memory-read"))};
    }
    try {
      byte[] bytes = adapter.memoryRead(mh, offset, length);
      return new Object[] {f.createOk(f.createListU8(bytes))};
    } catch (Error.Thrown e) {
      return new Object[] {f.createErr(encodeError(e.error()))};
    }
  }

  /**
   * {@code host-memory-write: func(memory-handle: u64, offset: u64, src: list<u8>) -> result<_,
   * error>}
   */
  Object[] hostMemoryWrite(Object[] args) {
    long mhRaw = ((ComponentVal) args[0]).asU64();
    long offset = ((ComponentVal) args[1]).asU64();
    byte[] src = asByteArray(args[2]);
    MemoryHandle mh = memoriesByRaw.get(mhRaw);
    if (mh == null) {
      return new Object[] {f.createErr(invalidHandleError("host-memory-write"))};
    }
    try {
      adapter.memoryWrite(mh, offset, src);
      // result<_, error>: ok payload is the unit type — wasmtime accepts a bare `createOk(None)`
      // shape by convention.
      return new Object[] {f.createOk(f.createTuple(Collections.emptyList()))};
    } catch (Error.Thrown e) {
      return new Object[] {f.createErr(encodeError(e.error()))};
    }
  }

  /** {@code host-module-imports-count: func(module-handle: u64) -> u32} */
  Object[] hostModuleImportsCount(Object[] args) {
    long mhRaw = ((ComponentVal) args[0]).asU64();
    ModuleHandle mh = modulesByRaw.get(mhRaw);
    if (mh == null) {
      return new Object[] {f.createU32(0L)};
    }
    return new Object[] {f.createU32((long) adapter.moduleImports(mh).size())};
  }

  /** {@code host-module-import-at: func(module-handle: u64, index: u32) -> list<u8>} */
  Object[] hostModuleImportAt(Object[] args) {
    long mhRaw = ((ComponentVal) args[0]).asU64();
    int index = (int) ((ComponentVal) args[1]).asU32();
    ModuleHandle mh = modulesByRaw.get(mhRaw);
    if (mh == null) {
      return new Object[] {f.createListU8(new byte[0])};
    }
    List<HostEngine.Pair<ImportKey, ExternalType>> list = adapter.moduleImports(mh);
    if (index < 0 || index >= list.size()) {
      return new Object[] {f.createListU8(new byte[0])};
    }
    HostEngine.Pair<ImportKey, ExternalType> row = list.get(index);
    byte[] bytes = encodeImportDescriptor(row.first(), row.second());
    return new Object[] {f.createListU8(bytes)};
  }

  // ---------------------------------------------------------------------------
  // host-create-host-func trampoline.
  // ---------------------------------------------------------------------------

  private ExportFunction buildHostFuncTrampoline(long callbackId, FuncType type) {
    return (long... rawArgs) -> {
      ComponentInstance rg = this.runtimeGuest;
      if (rg == null) {
        throw new Error.Thrown(
            Error.trap(
                TrapCode.other(
                    "host-create-host-func trampoline (callback-id="
                        + Long.toUnsignedString(callbackId)
                        + ") invoked before JvmTransportPrimitives.attachRuntimeGuest — "
                        + "the WIT-native lane needs the componentized runtime-guest "
                        + "ComponentInstance attached post-instantiation so the trampoline "
                        + "can route through wasmos:host/embedder-api@0.1.0"
                        + "#dispatch-host-callback.")));
      }
      // Encode the flat rawArgs into a value-frame buffer laid out exactly like
      // wasmcm_dispatch_host_func's args frame — u32 count | { u32 tag, u32 pad, u64 lo,
      // u64 hi } * count, 24-byte stride. Sibling to WasmcmRuntimeGuestLoader's
      // buildHostFuncTrampoline on the raw-extern lane so the two wires share the same
      // host_func_registry singleton on the guest side.
      byte[] argFrame = encodeArgsValueFrame(type, rawArgs);
      Object rawResult;
      try {
        rawResult =
            rg.invokeWit(
                WIT_DISPATCH_HOST_CALLBACK, WitU64.of(callbackId), bytesToWitListU8(argFrame));
      } catch (RuntimeException e) {
        throw new Error.Thrown(
            Error.trap(
                TrapCode.other(
                    "dispatch-host-callback invokeWit threw (callback-id="
                        + Long.toUnsignedString(callbackId)
                        + "): "
                        + e.getMessage())));
      }
      if (!(rawResult instanceof WitResult)) {
        throw new Error.Thrown(
            Error.trap(
                TrapCode.other(
                    "dispatch-host-callback returned non-WitResult shape (callback-id="
                        + Long.toUnsignedString(callbackId)
                        + "): "
                        + (rawResult == null ? "null" : rawResult.getClass().getName()))));
      }
      WitResult wr = (WitResult) rawResult;
      if (wr.isErr()) {
        throw new Error.Thrown(errorFromDispatchErr(callbackId, wr));
      }
      byte[] resultFrame = extractWitListU8Bytes(wr.getOk().orElse(null));
      return unpackResultsValueFrame(type, resultFrame);
    };
  }

  /**
   * Pack a flat {@code long[]} of Endive-conventioned raw args into the wasmcm value-frame wire.
   * Layout matches {@code wasmcm_dispatch_host_func}: {@code u32 count | { u32 tag, u32 pad, u64
   * lo, u64 hi } * count}. Flat slot allocation per {@link ValType} mirrors the raw-extern lane's
   * {@code WasmcmRuntimeGuestLoader#buildHostFuncTrampoline} — one slot per param except {@link
   * ValType#V128} which consumes two.
   */
  private static byte[] encodeArgsValueFrame(FuncType type, long[] rawArgs) {
    int argCount = type.params().size();
    ByteBuffer bb = ByteBuffer.allocate(4 + 24 * argCount).order(ByteOrder.LITTLE_ENDIAN);
    bb.putInt(argCount);
    int flatIdx = 0;
    for (int i = 0; i < argCount; i++) {
      ValType vt = type.params().get(i);
      int tag = valTypeTag(vt);
      long lo;
      long hi = 0L;
      switch (vt) {
        case I32:
          lo = ((long) (int) rawArgs[flatIdx++]) & 0xFFFFFFFFL;
          break;
        case I64:
          lo = rawArgs[flatIdx++];
          break;
        case F32:
          lo = ((long) (int) rawArgs[flatIdx++]) & 0xFFFFFFFFL;
          break;
        case F64:
          lo = rawArgs[flatIdx++];
          break;
        case V128:
          lo = rawArgs[flatIdx++];
          hi = rawArgs[flatIdx++];
          break;
        case FUNCREF:
        case EXTERNREF:
          lo = rawArgs[flatIdx++];
          break;
        default:
          throw new IllegalStateException(vt.name());
      }
      int base = 4 + i * 24;
      bb.putInt(base, tag);
      bb.putInt(base + 4, 0);
      bb.putLong(base + 8, lo);
      bb.putLong(base + 16, hi);
    }
    return bb.array();
  }

  /**
   * Unpack a value-frame buffer emitted by {@code dispatch-host-callback}'s ok arm back into a flat
   * {@code long[]} the Endive ExportFunction contract speaks. Symmetric to {@link
   * #encodeArgsValueFrame} and mirrors {@code WasmcmRuntimeGuestLoader#unpackHostFuncResults} on
   * the raw-extern lane.
   */
  private static long[] unpackResultsValueFrame(FuncType type, byte[] frame) {
    int expected = type.results().size();
    if (expected == 0 || frame == null || frame.length == 0) {
      return new long[0];
    }
    if (frame.length < 4) {
      throw new IllegalStateException("dispatch-host-callback result frame too short");
    }
    ByteBuffer bb = ByteBuffer.wrap(frame).order(ByteOrder.LITTLE_ENDIAN);
    int count = bb.getInt(0);
    if (count != expected) {
      throw new IllegalStateException(
          "dispatch-host-callback returned "
              + count
              + " results but signature declared "
              + expected);
    }
    int flatWidth = 0;
    for (ValType vt : type.results()) {
      flatWidth += (vt == ValType.V128 ? 2 : 1);
    }
    long[] flat = new long[flatWidth];
    int flatIdx = 0;
    for (int i = 0; i < count; i++) {
      int base = 4 + i * 24;
      long lo = bb.getLong(base + 8);
      long hi = bb.getLong(base + 16);
      ValType vt = type.results().get(i);
      switch (vt) {
        case I32:
        case F32:
          flat[flatIdx++] = (int) lo;
          break;
        case I64:
        case F64:
        case FUNCREF:
        case EXTERNREF:
          flat[flatIdx++] = lo;
          break;
        case V128:
          flat[flatIdx++] = lo;
          flat[flatIdx++] = hi;
          break;
        default:
          throw new IllegalStateException(vt.name());
      }
    }
    return flat;
  }

  /**
   * Materialise a {@code list<u8>} {@link WitList} from a byte buffer for the {@code args-frame}
   * parameter of {@code dispatch-host-callback}. {@link WitList#of(java.util.List)} demands a
   * non-empty element list; a zero-arg trampoline still produces a 4-byte frame (the count header),
   * so this is always populated by construction — the length-guard is defensive.
   */
  private static WitList bytesToWitListU8(byte[] frame) {
    List<WitValue> elems = new ArrayList<>(frame.length);
    for (byte b : frame) {
      elems.add(WitU8.of(b));
    }
    if (elems.isEmpty()) {
      elems.add(WitU8.of((byte) 0));
    }
    return WitList.of(elems);
  }

  /** Convert the ok payload of {@code dispatch-host-callback} back into a byte buffer. */
  private static byte[] extractWitListU8Bytes(WitValue val) {
    if (val == null) {
      return new byte[0];
    }
    if (val instanceof WitList) {
      List<WitValue> elems = ((WitList) val).getElements();
      byte[] out = new byte[elems.size()];
      for (int i = 0; i < out.length; i++) {
        WitValue e = elems.get(i);
        if (e instanceof WitU8) {
          out[i] = ((WitU8) e).getValue();
        } else {
          Object j = e.toJava();
          if (j instanceof Number) {
            out[i] = (byte) (((Number) j).intValue() & 0xFF);
          } else {
            throw new IllegalStateException(
                "dispatch-host-callback ok list<u8> element is not a u8: "
                    + e.getClass().getName());
          }
        }
      }
      return out;
    }
    Object j = val.toJava();
    if (j instanceof byte[]) {
      return (byte[]) j;
    }
    if (j instanceof List) {
      List<?> lj = (List<?>) j;
      byte[] out = new byte[lj.size()];
      for (int i = 0; i < out.length; i++) {
        Object x = lj.get(i);
        if (x instanceof Number) {
          out[i] = (byte) (((Number) x).intValue() & 0xFF);
        } else {
          throw new IllegalStateException(
              "dispatch-host-callback ok payload element not numeric: " + x);
        }
      }
      return out;
    }
    throw new IllegalStateException(
        "dispatch-host-callback ok payload has unexpected shape: " + val.getClass().getName());
  }

  /**
   * Map an err payload from {@code dispatch-host-callback} into an Endive-side {@link Error}. The
   * WIT err arm is {@code record error { code: error-code, message: string }}; guest-side codec is
   * {@code wasmcm-runtime-guest::wit_bindings::err_of_engine_wit}. Trap-flavoured errors surface
   * with {@link TrapCode#other(String)} carrying the guest's message verbatim so an embedder that
   * pattern-matches the raw-wire trap strings still finds them.
   */
  private static Error errorFromDispatchErr(long callbackId, WitResult wr) {
    WitValue errVal = wr.getErr().orElse(null);
    String code = "other";
    String message = "";
    if (errVal instanceof WitRecord) {
      WitRecord rec = (WitRecord) errVal;
      WitValue codeField = rec.getField("code");
      WitValue msgField = rec.getField("message");
      if (codeField instanceof WitEnum) {
        code = ((WitEnum) codeField).getDiscriminant();
      }
      if (msgField instanceof WitString) {
        message = ((WitString) msgField).getValue();
      }
    } else if (errVal != null) {
      message = "unexpected err shape: " + errVal.getClass().getName();
    }
    String diag =
        "dispatch-host-callback (callback-id="
            + Long.toUnsignedString(callbackId)
            + ") returned "
            + code
            + ": "
            + message;
    if ("trap".equals(code)) {
      return Error.trap(TrapCode.other(diag));
    }
    if ("host-callback-failed".equals(code)) {
      return Error.io(diag);
    }
    if ("invalid-component".equals(code)) {
      return Error.invalid(diag);
    }
    if ("unsatisfied-import".equals(code)) {
      return Error.unlinkable(diag);
    }
    if ("missing-export".equals(code)) {
      return Error.invalid(diag);
    }
    if ("wit-mismatch".equals(code)) {
      return Error.invalid(diag);
    }
    return Error.io(diag);
  }

  // ---------------------------------------------------------------------------
  // Error / result plumbing — matches the wasmcm-runtime-guest wire.
  // ---------------------------------------------------------------------------

  private ComponentVal encodeError(Error err) {
    int tag = errTagOfKind(err.kind());
    String msg = err.message();
    if (msg == null) {
      msg = err.kind().name();
    }
    int trapSub = 0;
    if (err.kind() == Error.Kind.TRAP && err.trap() != null) {
      trapSub = trapSubtagOf(err.trap());
    }
    return makeErrorRecord(tag, msg, trapSub);
  }

  private ComponentVal makeErrorRecord(int tag, String message, int trapSub) {
    // record error { tag: u32, message: string, trap-subtag: u32 }
    Map<String, ComponentVal> fields = new java.util.LinkedHashMap<>();
    fields.put("tag", f.createU32((long) tag & 0xFFFFFFFFL));
    fields.put("message", f.createString(message == null ? "" : message));
    fields.put("trap-subtag", f.createU32((long) trapSub & 0xFFFFFFFFL));
    return f.createRecord(fields);
  }

  private ComponentVal invalidHandleError(String site) {
    return makeErrorRecord(HOST_ERR_INVALID_HANDLE, site + ": invalid handle", 0);
  }

  private static int errTagOfKind(Error.Kind k) {
    switch (k) {
      case MALFORMED:
        return HOST_ERR_MALFORMED;
      case INVALID:
        return HOST_ERR_INVALID;
      case UNLINKABLE:
        return HOST_ERR_UNLINKABLE;
      case UNINSTANTIABLE:
        return HOST_ERR_UNINSTANTIABLE;
      case COMPILE:
        return HOST_ERR_COMPILE;
      case TRAP:
        return HOST_ERR_TRAP;
      case UNSUPPORTED_FEATURE:
        return HOST_ERR_UNSUPPORTED;
      case INVALID_HANDLE:
        return HOST_ERR_INVALID_HANDLE;
      case IO:
      default:
        return HOST_ERR_IO;
    }
  }

  private static int trapSubtagOf(TrapCode tc) {
    switch (tc.kind()) {
      case UNREACHABLE:
        return 0;
      case MEMORY_OUT_OF_BOUNDS:
        return 1;
      case TABLE_OUT_OF_BOUNDS:
        return 2;
      case INDIRECT_CALL_TYPE_MISMATCH:
        return 3;
      case INTEGER_DIVIDE_BY_ZERO:
        return 4;
      case INTEGER_OVERFLOW:
        return 5;
      case INVALID_CONVERSION_TO_INTEGER:
        return 6;
      case NULL_REFERENCE:
        return 7;
      case CAST_FAILURE:
        return 8;
      case STACK_OVERFLOW:
        return 9;
      case INTERRUPTED:
        return 10;
      default:
        return 11;
    }
  }

  // ---------------------------------------------------------------------------
  // Argument marshalling.
  // ---------------------------------------------------------------------------

  private static byte[] asByteArray(Object arg) {
    ComponentVal val = (ComponentVal) arg;
    if (!val.isList()) {
      throw new IllegalStateException("expected list<u8>; got " + val.getType());
    }
    try {
      return val.asByteArray();
    } catch (UnsupportedOperationException ignored) {
      // Fall through to per-element extraction.
    }
    List<ComponentVal> elems = val.asList();
    byte[] out = new byte[elems.size()];
    for (int i = 0; i < out.length; i++) {
      out[i] = (byte) (elems.get(i).asU8() & 0xFF);
    }
    return out;
  }

  // ---------------------------------------------------------------------------
  // Wire codec — value frames, imports frames, func-type blobs, import descriptors.
  // Layouts mirror wasmcm_runtime_guest::codec / host_imports for byte-for-byte parity
  // with the raw-extern lane.
  // ---------------------------------------------------------------------------

  /** Value frame: {@code u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } * count}. */
  private static List<Value> decodeValueFrame(byte[] frame) {
    if (frame == null || frame.length < 4) {
      return Collections.emptyList();
    }
    ByteBuffer bb = ByteBuffer.wrap(frame).order(ByteOrder.LITTLE_ENDIAN);
    int count = bb.getInt();
    List<Value> out = new ArrayList<>(count);
    for (int i = 0; i < count; i++) {
      int base = 4 + i * 24;
      int tag = bb.getInt(base);
      long lo = bb.getLong(base + 8);
      long hi = bb.getLong(base + 16);
      out.add(decodeValue(tag, lo, hi));
    }
    return out;
  }

  private static byte[] encodeValueFrame(List<Value> values) {
    int count = values.size();
    ByteBuffer bb = ByteBuffer.allocate(4 + 24 * count).order(ByteOrder.LITTLE_ENDIAN);
    bb.putInt(count);
    for (int i = 0; i < count; i++) {
      Value v = values.get(i);
      int base = 4 + i * 24;
      long[] pl = valuePayload(v);
      bb.putInt(base, valTypeTag(v.type()));
      bb.putInt(base + 4, 0);
      bb.putLong(base + 8, pl[0]);
      bb.putLong(base + 16, pl[1]);
    }
    return bb.array();
  }

  private static Value decodeValue(int tag, long lo, long hi) {
    switch (tag) {
      case HOST_VT_I32:
        return Value.i32((int) lo);
      case HOST_VT_I64:
        return Value.i64(lo);
      case HOST_VT_F32:
        return Value.f32(Float.intBitsToFloat((int) lo));
      case HOST_VT_F64:
        return Value.f64(Double.longBitsToDouble(lo));
      case HOST_VT_V128:
        return Value.v128(lo, hi);
      case HOST_VT_FUNCREF:
        return Value.funcref(lo);
      case HOST_VT_EXTERNREF:
        return Value.externref(lo);
      default:
        throw new IllegalStateException("unknown value tag " + tag);
    }
  }

  private static long[] valuePayload(Value v) {
    switch (v.type()) {
      case I32:
        return new long[] {((long) v.asI32()) & 0xFFFFFFFFL, 0L};
      case I64:
        return new long[] {v.asI64(), 0L};
      case F32:
        return new long[] {((long) Float.floatToRawIntBits(v.asF32())) & 0xFFFFFFFFL, 0L};
      case F64:
        return new long[] {Double.doubleToRawLongBits(v.asF64()), 0L};
      case V128:
        return new long[] {v.v128Lo(), v.v128Hi()};
      case FUNCREF:
        return new long[] {v.funcrefId(), 0L};
      case EXTERNREF:
        return new long[] {v.externrefId(), 0L};
      default:
        throw new IllegalStateException(v.type().name());
    }
  }

  private static int valTypeTag(ValType t) {
    switch (t) {
      case I32:
        return HOST_VT_I32;
      case I64:
        return HOST_VT_I64;
      case F32:
        return HOST_VT_F32;
      case F64:
        return HOST_VT_F64;
      case V128:
        return HOST_VT_V128;
      case FUNCREF:
        return HOST_VT_FUNCREF;
      case EXTERNREF:
        return HOST_VT_EXTERNREF;
      default:
        throw new IllegalStateException(t.name());
    }
  }

  private static ValType valTypeOfTag(int tag) {
    switch (tag) {
      case HOST_VT_I32:
        return ValType.I32;
      case HOST_VT_I64:
        return ValType.I64;
      case HOST_VT_F32:
        return ValType.F32;
      case HOST_VT_F64:
        return ValType.F64;
      case HOST_VT_V128:
        return ValType.V128;
      case HOST_VT_FUNCREF:
        return ValType.FUNCREF;
      case HOST_VT_EXTERNREF:
        return ValType.EXTERNREF;
      default:
        throw new IllegalStateException("unknown val-type tag " + tag);
    }
  }

  /**
   * Imports frame row: {@code u32 mod_ptr | u32 mod_len | u32 name_ptr | u32 name_len | u32 kind |
   * u32 pad | u64 handle_raw}.
   *
   * <p><b>Task-61A wire.</b> The runtime-guest inlines each row's module + name UTF-8 bytes at the
   * tail of the frame, immediately after the last row. {@code mod_ptr / name_ptr} in each row
   * remain absolute guest-memory addresses ({@code frame_ptr + tail_offset}) so the raw-extern lane
   * (which shares linear memory with the guest) keeps working via {@code memory.readBytes(mod_ptr,
   * mod_len)}. On the WIT-native lane the frame is copied whole across the Canonical ABI —
   * including the inlined tail — so this decoder walks the tail via a running offset (starting at
   * {@code 4 + count * 32}) and ignores the ptr fields entirely, since the guest addresses are
   * meaningless in the host's address space. Kinds + handle-raw are still read directly from the
   * row. Sibling to the guest encoder in {@code
   * wasmcm_runtime_guest::host_engine::HostEngineWasm::instantiate} and the raw-extern JVM decoder
   * in {@code WasmcmRuntimeGuestLoader.java}.
   */
  private List<ExternImport> decodeImportsFrame(byte[] frame) {
    if (frame == null || frame.length == 0) {
      return Collections.emptyList();
    }
    if (frame.length < 4) {
      throw new IllegalStateException("imports frame too short for count header");
    }
    ByteBuffer bb = ByteBuffer.wrap(frame).order(ByteOrder.LITTLE_ENDIAN);
    int count = bb.getInt(0);
    int rowsEnd = 4 + 32 * count;
    if (frame.length < rowsEnd) {
      throw new IllegalStateException(
          "imports frame shorter than declared count implies (need " + rowsEnd + ")");
    }
    int tailOff = rowsEnd;
    List<ExternImport> out = new ArrayList<>(count);
    for (int i = 0; i < count; i++) {
      int rowBase = 4 + i * 32;
      int modLen = bb.getInt(rowBase + 4);
      int nameLen = bb.getInt(rowBase + 12);
      int kind = bb.getInt(rowBase + 16);
      long handleRaw = bb.getLong(rowBase + 24);
      if (modLen < 0 || nameLen < 0) {
        throw new IllegalStateException(
            "imports frame row "
                + i
                + " has negative length (mod="
                + modLen
                + ", name="
                + nameLen
                + ")");
      }
      if ((long) tailOff + modLen + nameLen > frame.length) {
        throw new IllegalStateException(
            "imports frame inline-strings tail truncated at row "
                + i
                + " (need "
                + ((long) tailOff + modLen + nameLen)
                + ", have "
                + frame.length
                + ")");
      }
      String moduleStr =
          modLen == 0 ? "" : new String(frame, tailOff, modLen, StandardCharsets.UTF_8);
      tailOff += modLen;
      String nameStr =
          nameLen == 0 ? "" : new String(frame, tailOff, nameLen, StandardCharsets.UTF_8);
      tailOff += nameLen;
      ImportKey key = new ImportKey(moduleStr, nameStr);
      ExternBinding binding;
      switch (kind) {
        case HOST_EBK_CORE_FUNC:
          FuncHandle fh = funcsByRaw.get(handleRaw);
          if (fh == null) {
            throw new IllegalStateException(
                "imports frame references unknown func handle "
                    + Long.toUnsignedString(handleRaw)
                    + " for ("
                    + moduleStr
                    + ", "
                    + nameStr
                    + ")");
          }
          binding = ExternBinding.coreFunc(fh);
          break;
        case HOST_EBK_MEMORY:
          MemoryHandle mh = memoriesByRaw.get(handleRaw);
          if (mh == null) {
            throw new IllegalStateException(
                "imports frame references unknown memory handle "
                    + Long.toUnsignedString(handleRaw)
                    + " for ("
                    + moduleStr
                    + ", "
                    + nameStr
                    + ")");
          }
          binding = ExternBinding.memory(mh);
          break;
        case HOST_EBK_TABLE:
        case HOST_EBK_GLOBAL:
          throw new IllegalStateException(
              "imports frame requests binding kind "
                  + kind
                  + " for ("
                  + moduleStr
                  + ", "
                  + nameStr
                  + ") — table/global bindings not yet wired on this transport lane");
        default:
          throw new IllegalStateException("imports frame carries unknown binding kind " + kind);
      }
      out.add(new ExternImport(key, binding));
    }
    return out;
  }

  /** {@code u32 params_len | u32 results_len | u8[params_len] | u8[results_len]}. */
  private static FuncType decodeFuncType(byte[] bytes) {
    if (bytes.length < 8) {
      throw new IllegalStateException("func-type blob too short: " + bytes.length);
    }
    ByteBuffer bb = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN);
    int paramsLen = bb.getInt(0);
    int resultsLen = bb.getInt(4);
    if (8 + paramsLen + resultsLen > bytes.length) {
      throw new IllegalStateException(
          "func-type blob length header ("
              + paramsLen
              + " + "
              + resultsLen
              + ") exceeds buffer length "
              + bytes.length);
    }
    List<ValType> params = new ArrayList<>(paramsLen);
    for (int i = 0; i < paramsLen; i++) {
      params.add(valTypeOfTag(bytes[8 + i] & 0xFF));
    }
    List<ValType> results = new ArrayList<>(resultsLen);
    for (int i = 0; i < resultsLen; i++) {
      results.add(valTypeOfTag(bytes[8 + paramsLen + i] & 0xFF));
    }
    return new FuncType(params, results);
  }

  /**
   * Import descriptor wire layout (matches {@code
   * WasmcmRuntimeGuestLoader::encodeImportDescriptor}): {@code u32 mod_len | u32 name_len | u32
   * kind | u32 payload_len | u8[mod_len] | u8[name_len] | u8[payload_len]}.
   */
  private static byte[] encodeImportDescriptor(ImportKey key, ExternalType ext) {
    byte[] modBytes = key.module().getBytes(StandardCharsets.UTF_8);
    byte[] nameBytes = key.name().getBytes(StandardCharsets.UTF_8);
    int kind = externTypeKind(ext);
    byte[] payload = encodeExternPayload(ext);
    ByteBuffer bb =
        ByteBuffer.allocate(16 + modBytes.length + nameBytes.length + payload.length)
            .order(ByteOrder.LITTLE_ENDIAN);
    bb.putInt(modBytes.length);
    bb.putInt(nameBytes.length);
    bb.putInt(kind);
    bb.putInt(payload.length);
    bb.put(modBytes);
    bb.put(nameBytes);
    bb.put(payload);
    return bb.array();
  }

  private static int externTypeKind(ExternalType ext) {
    switch (ext.kind()) {
      case FUNC:
        return HOST_ETK_FUNC;
      case MEMORY:
        return HOST_ETK_MEMORY;
      case TABLE:
        return HOST_ETK_TABLE;
      case GLOBAL:
        return HOST_ETK_GLOBAL;
      default:
        throw new IllegalStateException("unknown extern kind " + ext.kind());
    }
  }

  private static byte[] encodeExternPayload(ExternalType ext) {
    switch (ext.kind()) {
      case FUNC:
        {
          FuncType ft = ext.func();
          int paramsLen = ft.params().size();
          int resultsLen = ft.results().size();
          ByteBuffer bb =
              ByteBuffer.allocate(8 + paramsLen + resultsLen).order(ByteOrder.LITTLE_ENDIAN);
          bb.putInt(paramsLen);
          bb.putInt(resultsLen);
          for (ValType v : ft.params()) {
            bb.put((byte) valTypeTag(v));
          }
          for (ValType v : ft.results()) {
            bb.put((byte) valTypeTag(v));
          }
          return bb.array();
        }
      case MEMORY:
        {
          MemoryType mt = ext.memory();
          ByteBuffer bb = ByteBuffer.allocate(19).order(ByteOrder.LITTLE_ENDIAN);
          bb.putLong(mt.minPages());
          bb.putLong(mt.maxPages().orElse(0L));
          bb.put((byte) (mt.maxPages().isPresent() ? 1 : 0));
          bb.put((byte) (mt.shared() ? 1 : 0));
          bb.put((byte) (mt.is64() ? 1 : 0));
          return bb.array();
        }
      case TABLE:
        {
          TableType tt = ext.table();
          ByteBuffer bb = ByteBuffer.allocate(10).order(ByteOrder.LITTLE_ENDIAN);
          bb.put((byte) valTypeTag(tt.element()));
          bb.put((byte) (tt.max().isPresent() ? 1 : 0));
          bb.putInt(tt.min());
          bb.putInt(tt.max().orElse(0));
          return bb.array();
        }
      case GLOBAL:
        {
          ByteBuffer bb = ByteBuffer.allocate(2).order(ByteOrder.LITTLE_ENDIAN);
          bb.put((byte) valTypeTag(ext.global().content()));
          bb.put((byte) (ext.global().mutable() ? 1 : 0));
          return bb.array();
        }
      default:
        throw new IllegalStateException("unknown extern kind " + ext.kind());
    }
  }

  /** {@code (generation << 32) | (slot + 1)} — reserved 0 for "null". */
  private static long handleToRaw(Handle<?> h) {
    long gen = ((long) h.generation()) & 0xFFFFFFFFL;
    long slotPlusOne = (((long) h.index()) & 0xFFFFFFFFL) + 1L;
    return (gen << 32) | slotPlusOne;
  }
}
