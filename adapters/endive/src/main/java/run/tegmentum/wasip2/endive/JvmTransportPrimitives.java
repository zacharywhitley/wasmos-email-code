package run.tegmentum.wasip2.endive;

import ai.tegmentum.wasmtime4j.component.ComponentVal;
import ai.tegmentum.wasmtime4j.component.ComponentValFactory;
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
 * <h2>host-create-host-func caveat</h2>
 *
 * <p>{@link #hostCreateHostFunc} is the one primitive that cannot be implemented purely on the JVM
 * side of the WIT-native lane. In the raw-extern lane the trampoline that host-create-host-func
 * mints calls back into the guest's core-Wasm export {@code wasmcm_dispatch_host_func}, whose sole
 * job is to look up the callback registered under the opaque {@code callback-id} and re-enter the
 * guest closure that ultimately fires {@code embedder-callbacks.host-call(provider, funcIdx,
 * args)}. The componentized guest blob still ships that dispatch in its inner core module (visible
 * via {@code wasm-tools print}), but no path exists through {@code wasmtime4j-provider}'s {@code
 * ComponentInstance} API to reach a core-module export of the wrapped inner module. The trampoline
 * this class synthesises therefore surfaces a clean {@link Error.Kind#UNSUPPORTED_FEATURE} at
 * invocation time, naming the gap; the sandwich flow reaches this primitive (canon-lower ⇒
 * HostCallback synthesis in {@code wasmcm-runtime::synthesize_canon_lower_func}) so the sandwich
 * test remains blocked until the componentized runtime-guest either promotes {@code
 * wasmcm_dispatch_host_func} to a WIT-level export or the dispatch is refactored to route directly
 * through {@code embedder-callbacks.host-call} (retiring the trampoline chain entirely).
 */
public final class JvmTransportPrimitives {

  /** Fully-qualified WIT interface id — used to build the per-function import paths. */
  public static final String WIT_INTERFACE = "wasmos:host/transport@0.1.0";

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
   * <p>See class-level javadoc for the componentized-blob gap: the synthesised trampoline surfaces
   * a clean {@link Error.Kind#UNSUPPORTED_FEATURE} at invocation time because the WIT-native lane
   * has no way to reach the guest's inner-module {@code wasmcm_dispatch_host_func} export.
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
      // See class-level javadoc — the WIT-native lane cannot re-enter the componentized
      // runtime-guest through wasmcm_dispatch_host_func. Any invocation of this trampoline
      // signals a genuine architectural gap; surface it as a trap rather than a silent 0.
      throw new Error.Thrown(
          Error.trap(
              TrapCode.other(
                  "host-create-host-func trampoline (callback-id="
                      + Long.toUnsignedString(callbackId)
                      + ") invoked on the WIT-native lane — the componentized "
                      + "wasmcm_runtime_guest blob does not expose "
                      + "`wasmcm_dispatch_host_func` at the WIT layer, so the trampoline "
                      + "cannot re-enter the guest's callback registry. This blocks the "
                      + "sandwich test's HostProvider callback wire. See "
                      + "JvmTransportPrimitives.java's class javadoc for the "
                      + "wasm-cm-side change needed to close this gap.")));
    };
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
   * <p><b>Known wire mismatch — TODO(task-59.instantiate-with-imports).</b> The runtime-guest's
   * frame encoder ({@code wasmcm_runtime_guest::host_engine::HostEngineWasm::instantiate}) writes
   * {@code mod_ptr / name_ptr} as raw guest-memory {@code u32} pointers, dispatch-scratch allocated
   * per row. The raw-extern lane shares the guest's linear memory so those pointers dereference
   * cleanly via {@code memory.readBytes(namePtr, nameLen)}. The WIT-native lane transports the
   * frame as a self-contained {@code list<u8>} across the Canonical ABI — the bytes are a copy, but
   * the pointer values still name locations in the runtime-guest's OWN linear memory the host
   * cannot reach through wasmtime4j-provider's {@link
   * ai.tegmentum.webassembly4j.api.ComponentInstance} API. This decoder treats the ptr slots as
   * offsets into the frame (the shape that would work with an inlined-strings encoding); when the
   * guest emits guest-memory pointers, the resulting out-of-bounds surfaces as {@link
   * IllegalStateException} from {@link #extractString} and the WIT-native path fails loudly rather
   * than silently mis-linking. Closing the gap needs a wasm-cm-side change: either inline the
   * module/name UTF-8 bytes into the frame tail (host-side decoder already expects that shape) or
   * promote the frame to a WIT record shape that carries strings directly.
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
    int expectedRows = 4 + 32 * count;
    if (frame.length < expectedRows) {
      throw new IllegalStateException(
          "imports frame shorter than declared count implies (need " + expectedRows + ")");
    }
    List<ExternImport> out = new ArrayList<>(count);
    for (int i = 0; i < count; i++) {
      int rowBase = 4 + i * 32;
      int modOff = bb.getInt(rowBase);
      int modLen = bb.getInt(rowBase + 4);
      int nameOff = bb.getInt(rowBase + 8);
      int nameLen = bb.getInt(rowBase + 12);
      int kind = bb.getInt(rowBase + 16);
      long handleRaw = bb.getLong(rowBase + 24);
      String moduleStr = extractString(frame, modOff, modLen);
      String nameStr = extractString(frame, nameOff, nameLen);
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

  private static String extractString(byte[] frame, int off, int len) {
    if (len == 0) {
      return "";
    }
    if (off < 0 || len < 0 || (long) off + len > frame.length) {
      throw new IllegalStateException(
          "imports frame string (off=" + off + ", len=" + len + ") out of bounds");
    }
    return new String(frame, off, len, StandardCharsets.UTF_8);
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
