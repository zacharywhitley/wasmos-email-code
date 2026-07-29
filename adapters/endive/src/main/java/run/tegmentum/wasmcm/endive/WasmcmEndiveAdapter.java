package run.tegmentum.wasmcm.endive;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Optional;
import java.util.OptionalInt;
import run.endive.runtime.ExportFunction;
import run.endive.runtime.GlobalInstance;
import run.endive.runtime.ImportFunction;
import run.endive.runtime.ImportValues;
import run.endive.runtime.Instance;
import run.endive.runtime.Memory;
import run.endive.runtime.TableInstance;
import run.endive.runtime.TrapException;
import run.endive.runtime.WasmFunctionHandle;
import run.endive.wasm.InvalidException;
import run.endive.wasm.MalformedException;
import run.endive.wasm.Parser;
import run.endive.wasm.UninstantiableException;
import run.endive.wasm.UnlinkableException;
import run.endive.wasm.WasmEngineException;
import run.endive.wasm.WasmModule;
import run.endive.wasm.types.Export;
import run.endive.wasm.types.ExportSection;
import run.endive.wasm.types.FunctionImport;
import run.endive.wasm.types.FunctionType;
import run.endive.wasm.types.GlobalImport;
import run.endive.wasm.types.Import;
import run.endive.wasm.types.ImportSection;
import run.endive.wasm.types.MemoryImport;
import run.endive.wasm.types.MutabilityType;
import run.endive.wasm.types.TableImport;
import run.endive.wasm.types.TypeSection;

// Note: run.endive.wasm.types.ExternalType is a same-named enum on the Endive
// side (FUNCTION/MEMORY/TABLE/GLOBAL/TAG). Kept fully qualified below to avoid
// clashing with our own {@link run.tegmentum.wasmcm.endive.ExternalType}.

/**
 * The Endive-backed implementation of {@link HostEngine}.
 *
 * <p>This class is the entire scope of the WasmCM Endive adapter. Everything
 * else in this package is either a value / handle type or a helper. Adapter
 * authors targeting other runtimes duplicate this file, swap the Endive API
 * calls, and reuse the rest of the package unchanged.</p>
 *
 * <h2>Handle discipline</h2>
 *
 * <p>Handles are generation-checked: index into an internal slot array, paired
 * with a per-slot generation counter. Freed slots increment the generation, so
 * stale handles surface as {@link Error.Kind#INVALID_HANDLE} rather than
 * indexing into a live-but-different object. See ADR-002 §Handle discipline.</p>
 *
 * <h2>Trap surfacing</h2>
 *
 * <p>Endive throws {@link TrapException} / {@link WasmEngineException} for
 * trapping conditions; the adapter parses their messages against the table in
 * {@code docs/phase-0/04-endive-mapping.md} §Trap surfacing (implemented in
 * {@link TrapCode#classify(String)}).</p>
 *
 * <h2>Function imports</h2>
 *
 * <p>Function-import bodies are not host code. They dispatch through the
 * numeric callback pattern of {@link GuestDispatch}: each
 * {@link ExternBinding.Kind#FUNC} binding produces a {@link WasmFunctionHandle}
 * lambda that (a) forwards the {@code long[]} args back to
 * {@link GuestDispatch#invoke(long, FuncType, List)} and (b) returns the
 * dispatcher's result as {@code long[]}. Wire format is v1 per
 * {@code docs/dispatcher-frame.md}.</p>
 */
public final class WasmcmEndiveAdapter implements HostEngine {

    // -----------------------------------------------------------------
    // Handle stores.
    // -----------------------------------------------------------------

    private final Store<WasmModule> moduleStore = new Store<>();
    private final Store<Instance> instanceStore = new Store<>();
    private final Store<FuncSlot> funcStore = new Store<>();
    private final Store<Memory> memoryStore = new Store<>();
    private final Store<TableInstance> tableStore = new Store<>();
    private final Store<GlobalInstance> globalStore = new Store<>();

    private GuestDispatch dispatch;

    // -----------------------------------------------------------------
    // Capabilities.
    // -----------------------------------------------------------------

    @Override
    public EngineCapabilities engineCapabilities() {
        return EngineCapabilities.endive_1_0_1();
    }

    // -----------------------------------------------------------------
    // Modules.
    // -----------------------------------------------------------------

    @Override
    public ModuleHandle compile(byte[] bytes) {
        try {
            WasmModule m = Parser.parse(bytes);
            return new ModuleHandle(moduleStore.<ModuleHandle.Kind>insert(m));
        } catch (MalformedException e) {
            throw new Error.Thrown(Error.malformed(safeMsg(e)));
        } catch (InvalidException e) {
            throw new Error.Thrown(Error.invalid(safeMsg(e)));
        } catch (RuntimeException e) {
            throw new Error.Thrown(Error.compile(safeMsg(e)));
        }
    }

    @Override
    public List<Pair<ImportKey, ExternalType>> moduleImports(ModuleHandle m) {
        WasmModule module = requireModule(m);
        ImportSection imports = module.importSection();
        TypeSection types = module.typeSection();
        List<Pair<ImportKey, ExternalType>> out = new ArrayList<>(imports.importCount());
        for (int i = 0; i < imports.importCount(); i++) {
            Import imp = imports.getImport(i);
            ImportKey key = new ImportKey(imp.module(), imp.name());
            out.add(new Pair<>(key, describeImport(imp, types)));
        }
        return out;
    }

    @Override
    public List<Pair<String, ExternalType>> moduleExports(ModuleHandle m) {
        WasmModule module = requireModule(m);
        ExportSection exports = module.exportSection();
        TypeSection types = module.typeSection();
        List<Pair<String, ExternalType>> out = new ArrayList<>(exports.exportCount());
        for (int i = 0; i < exports.exportCount(); i++) {
            Export exp = exports.getExport(i);
            out.add(new Pair<>(exp.name(), describeExport(module, exp, types)));
        }
        return out;
    }

    // -----------------------------------------------------------------
    // Instances.
    // -----------------------------------------------------------------

    @Override
    public InstanceHandle instantiate(ModuleHandle m, List<ExternImport> imports) {
        WasmModule module = requireModule(m);
        ImportValues.Builder ivb = ImportValues.builder();

        // Group ExternImport by kind for cross-referencing against the module's
        // declared imports. Order matters because Endive matches host-provided
        // imports to declared imports by position within each kind.
        Map<ImportKey, ExternImport> byKey = new HashMap<>();
        for (ExternImport ei : imports) {
            byKey.put(ei.key(), ei);
        }

        ImportSection modImports = module.importSection();
        TypeSection types = module.typeSection();
        for (int i = 0; i < modImports.importCount(); i++) {
            Import imp = modImports.getImport(i);
            ImportKey key = new ImportKey(imp.module(), imp.name());
            ExternImport supplied = byKey.get(key);
            if (supplied == null) {
                throw new Error.Thrown(Error.unlinkable("missing import: " + key));
            }
            switch (supplied.binding().kind()) {
                case FUNC:
                    ivb.addFunction(buildFuncImport(imp, supplied.binding().func(), types));
                    break;
                case CORE_FUNC:
                    // Wall 8 — the runtime hands in a FuncHandle that was
                    // either aliased from a prior core-instance export or
                    // synthesised via createHostFunc. Look it up in our
                    // funcStore and wire an Endive ImportFunction that
                    // trampolines through the stored ExportFunction.
                    ivb.addFunction(
                            buildCoreFuncImport(imp, supplied.binding().coreFunc(), types));
                    break;
                case MEMORY:
                case TABLE:
                case GLOBAL:
                    // The full memory/table/global external-binding surface will
                    // land alongside the guest CM runtime; the smoke test path
                    // exercises no-import instantiation, which is the base case.
                    throw new Error.Thrown(Error.unsupportedFeature(
                            "non-func extern-binding kinds not yet wired: "
                                    + supplied.binding().kind()));
            }
        }

        try {
            Instance inst = Instance.builder(module).withImportValues(ivb.build()).build();
            return new InstanceHandle(instanceStore.<InstanceHandle.Kind>insert(inst));
        } catch (UnlinkableException e) {
            throw new Error.Thrown(Error.unlinkable(safeMsg(e)));
        } catch (UninstantiableException e) {
            throw new Error.Thrown(Error.uninstantiable(safeMsg(e)));
        } catch (TrapException e) {
            throw new Error.Thrown(Error.trap(TrapCode.classify(safeMsg(e))));
        } catch (WasmEngineException e) {
            throw new Error.Thrown(Error.trap(TrapCode.classify(safeMsg(e))));
        }
    }

    @Override
    public Optional<FuncHandle> instanceExportFunc(InstanceHandle i, String name) {
        Instance inst = requireInstance(i);
        try {
            ExportFunction fn = inst.exports().function(name);
            FunctionType ft = inst.exportType(name);
            FuncSlot slot = new FuncSlot(fn, toWasmcm(ft));
            return Optional.of(new FuncHandle(funcStore.<FuncHandle.Kind>insert(slot)));
        } catch (InvalidException e) {
            return Optional.empty();
        }
    }

    @Override
    public Optional<MemoryHandle> instanceExportMemory(InstanceHandle i, String name) {
        Instance inst = requireInstance(i);
        try {
            Memory mem = inst.exports().memory(name);
            return Optional.of(new MemoryHandle(memoryStore.<MemoryHandle.Kind>insert(mem)));
        } catch (InvalidException e) {
            return Optional.empty();
        }
    }

    @Override
    public Optional<TableHandle> instanceExportTable(InstanceHandle i, String name) {
        Instance inst = requireInstance(i);
        try {
            TableInstance t = inst.exports().table(name);
            return Optional.of(new TableHandle(tableStore.<TableHandle.Kind>insert(t)));
        } catch (InvalidException e) {
            return Optional.empty();
        }
    }

    @Override
    public Optional<GlobalHandle> instanceExportGlobal(InstanceHandle i, String name) {
        Instance inst = requireInstance(i);
        try {
            GlobalInstance g = inst.exports().global(name);
            return Optional.of(new GlobalHandle(globalStore.<GlobalHandle.Kind>insert(g)));
        } catch (InvalidException e) {
            return Optional.empty();
        }
    }

    // -----------------------------------------------------------------
    // Functions.
    // -----------------------------------------------------------------

    @Override
    public FuncType funcTypeOf(FuncHandle f) {
        return requireFunc(f).type;
    }

    @Override
    public List<Value> call(FuncHandle f, List<Value> args) {
        FuncSlot slot = requireFunc(f);
        long[] rawArgs = packScalarArgs(slot.type.params(), args);
        try {
            long[] rawResults = slot.fn.apply(rawArgs);
            return unpackScalarResults(slot.type.results(), rawResults);
        } catch (TrapException e) {
            throw new Error.Thrown(Error.trap(TrapCode.classify(safeMsg(e))));
        } catch (WasmEngineException e) {
            throw new Error.Thrown(Error.trap(TrapCode.classify(safeMsg(e))));
        }
    }

    // -----------------------------------------------------------------
    // Memory.
    // -----------------------------------------------------------------

    @Override
    public MemoryType memoryTypeOf(MemoryHandle m) {
        Memory mem = requireMemory(m);
        Optional<Long> max = mem.maximumPages() == Integer.MAX_VALUE
                ? Optional.empty()
                : Optional.of((long) mem.maximumPages());
        return new MemoryType(mem.initialPages(), max, mem.shared(), false);
    }

    @Override
    public long memorySizePages(MemoryHandle m) { return requireMemory(m).pages(); }

    @Override
    public long memoryGrow(MemoryHandle m, long deltaPages) {
        Memory mem = requireMemory(m);
        int prev = mem.grow((int) deltaPages);
        if (prev == -1) {
            throw new Error.Thrown(Error.io("memory.grow failed"));
        }
        return prev;
    }

    @Override
    public byte[] memoryRead(MemoryHandle m, long offset, long length) {
        Memory mem = requireMemory(m);
        checkMemRange(mem, offset, length);
        return mem.readBytes((int) offset, (int) length);
    }

    @Override
    public void memoryWrite(MemoryHandle m, long offset, byte[] bytes) {
        Memory mem = requireMemory(m);
        checkMemRange(mem, offset, bytes.length);
        mem.write((int) offset, bytes);
    }

    @Override public int memoryReadU8(MemoryHandle m, long o) { return (int) requireMemory(m).readU8((int) o); }
    @Override public int memoryReadU16(MemoryHandle m, long o) { return (int) requireMemory(m).readU16((int) o); }
    @Override public int memoryReadU32(MemoryHandle m, long o) { return requireMemory(m).readInt((int) o); }
    @Override public long memoryReadU64(MemoryHandle m, long o) { return requireMemory(m).readLong((int) o); }
    @Override public float memoryReadF32(MemoryHandle m, long o) { return requireMemory(m).readFloat((int) o); }
    @Override public double memoryReadF64(MemoryHandle m, long o) { return requireMemory(m).readDouble((int) o); }

    @Override public void memoryWriteU8(MemoryHandle m, long o, int v) { requireMemory(m).writeByte((int) o, (byte) v); }
    @Override public void memoryWriteU16(MemoryHandle m, long o, int v) { requireMemory(m).writeShort((int) o, (short) v); }
    @Override public void memoryWriteU32(MemoryHandle m, long o, int v) { requireMemory(m).writeI32((int) o, v); }
    @Override public void memoryWriteU64(MemoryHandle m, long o, long v) { requireMemory(m).writeLong((int) o, v); }
    @Override public void memoryWriteF32(MemoryHandle m, long o, float v) { requireMemory(m).writeF32((int) o, v); }
    @Override public void memoryWriteF64(MemoryHandle m, long o, double v) { requireMemory(m).writeF64((int) o, v); }

    // -----------------------------------------------------------------
    // Tables.
    // -----------------------------------------------------------------

    @Override
    public TableType tableTypeOf(TableHandle t) {
        TableInstance ti = requireTable(t);
        ValType element = fromEndiveValType(ti.elementType());
        int min = (int) ti.limits().min();
        long max = ti.limits().max();
        OptionalInt maxOpt = max >= run.endive.wasm.types.TableLimits.LIMIT_MAX
                ? OptionalInt.empty() : OptionalInt.of((int) max);
        return new TableType(element, min, maxOpt);
    }

    @Override
    public int tableSize(TableHandle t) { return requireTable(t).size(); }

    @Override
    public int tableGrow(TableHandle t, int delta, Value init) {
        TableInstance ti = requireTable(t);
        int prev;
        if (init.type() == ValType.EXTERNREF) {
            prev = ti.growWithRef(delta, init.externrefId() == 0 ? null : Long.valueOf(init.externrefId()), null);
        } else {
            prev = ti.grow(delta, (int) init.funcrefId(), null);
        }
        if (prev == -1) {
            throw new Error.Thrown(Error.io("table.grow failed"));
        }
        return prev;
    }

    @Override
    public Value tableGet(TableHandle t, int index) {
        TableInstance ti = requireTable(t);
        if (ti.elementType().isObjectRef()) {
            Object obj = ti.objRef(index);
            return Value.externref(obj == null ? 0L : ((Number) obj).longValue());
        }
        int ref = ti.ref(index);
        return Value.funcref(ref);
    }

    @Override
    public void tableSet(TableHandle t, int index, Value v) {
        TableInstance ti = requireTable(t);
        if (v.type() == ValType.EXTERNREF) {
            long id = v.externrefId();
            ti.setObjRef(index, id == 0 ? null : Long.valueOf(id), null);
        } else {
            ti.setRef(index, (int) v.funcrefId(), null);
        }
    }

    // -----------------------------------------------------------------
    // Globals.
    // -----------------------------------------------------------------

    @Override
    public GlobalType globalTypeOf(GlobalHandle g) {
        GlobalInstance gi = requireGlobal(g);
        return new GlobalType(fromEndiveValType(gi.getType()),
                gi.getMutabilityType() == MutabilityType.Var);
    }

    @Override
    public Value globalGet(GlobalHandle g) {
        GlobalInstance gi = requireGlobal(g);
        ValType t = fromEndiveValType(gi.getType());
        switch (t) {
            case I32: return Value.i32((int) gi.getValue());
            case I64: return Value.i64(gi.getValue());
            case F32: return Value.f32(Float.intBitsToFloat((int) gi.getValue()));
            case F64: return Value.f64(Double.longBitsToDouble(gi.getValue()));
            case V128: return Value.v128(gi.getValueLow(), gi.getValueHigh());
            case FUNCREF: return Value.funcref(gi.getValue());
            case EXTERNREF:
                Object r = gi.getRefValue();
                return Value.externref(r == null ? 0L : ((Number) r).longValue());
            default: throw new IllegalStateException(t.name());
        }
    }

    @Override
    public void globalSet(GlobalHandle g, Value v) {
        GlobalInstance gi = requireGlobal(g);
        if (gi.getMutabilityType() != MutabilityType.Var) {
            throw new Error.Thrown(Error.invalid("global is immutable"));
        }
        switch (v.type()) {
            case I32: gi.setValue(v.asI32()); break;
            case I64: gi.setValue(v.asI64()); break;
            case F32: gi.setValue(Float.floatToRawIntBits(v.asF32())); break;
            case F64: gi.setValue(Double.doubleToRawLongBits(v.asF64())); break;
            case V128: gi.setValueLow(v.v128Lo()); gi.setValueHigh(v.v128Hi()); break;
            case FUNCREF: gi.setValue(v.funcrefId()); break;
            case EXTERNREF:
                long id = v.externrefId();
                gi.setRefValue(id == 0 ? null : Long.valueOf(id));
                break;
        }
    }

    // -----------------------------------------------------------------
    // Guest dispatcher registration.
    // -----------------------------------------------------------------

    @Override
    public void registerGuestDispatch(InstanceHandle dispatcher, String exportName) {
        Instance inst = requireInstance(dispatcher);
        this.dispatch = new GuestDispatch(inst, exportName);
    }

    /** Test-visible accessor. */
    public GuestDispatch guestDispatch() {
        return dispatch;
    }

    // -----------------------------------------------------------------
    // Import wiring.
    // -----------------------------------------------------------------

    /**
     * Wall 8 — register a caller-supplied {@link ExportFunction} as an
     * adapter-owned synthetic core func. The returned {@link FuncHandle}
     * carries the same generation-checked identity every other
     * adapter-issued handle does; it can be handed straight back to
     * {@link #instantiate} inside an {@link ExternBinding#coreFunc}
     * binding, or invoked via {@link #call(FuncHandle, List)}.
     *
     * <p>This is the Java side of the Rust {@code
     * HostEngineWasm::create_host_func} bridge: the loader binds
     * {@code env.host_create_host_func} to a handler that walks the
     * guest-supplied func-type + callback-id, constructs an
     * {@link ExportFunction} that trampolines back through the guest's
     * {@code wasmcm_dispatch_host_func} export, and calls this method
     * to register the resulting func.</p>
     */
    public FuncHandle createHostFunc(FuncType type, ExportFunction trampoline) {
        FuncSlot slot = new FuncSlot(
                Objects.requireNonNull(trampoline, "trampoline"),
                Objects.requireNonNull(type, "type"));
        return new FuncHandle(funcStore.<FuncHandle.Kind>insert(slot));
    }

    /**
     * Build an {@link ImportFunction} that satisfies {@code imp} by
     * routing the call through a previously-registered core func
     * handle. Wall 8 — used when the runtime wires a synthesised
     * host func into another core instance as an import.
     */
    private ImportFunction buildCoreFuncImport(Import imp, FuncHandle target, TypeSection types) {
        if (!(imp instanceof FunctionImport)) {
            throw new Error.Thrown(Error.unlinkable(
                    "expected function import for " + imp.module() + "." + imp.name()));
        }
        FunctionImport fi = (FunctionImport) imp;
        FunctionType endiveType = types.getType(fi.typeIndex());
        FuncSlot slot = requireFunc(target);
        // Sanity check: the target's signature must match the import's
        // declared type. Prevents a subtle mis-wiring where the runtime
        // hands in a handle whose stored FuncType disagrees with the
        // module's declared import — the guest would otherwise trap
        // deep inside Endive with a much less actionable message.
        FuncType declared = toWasmcm(endiveType);
        if (!slot.type.equals(declared)) {
            throw new Error.Thrown(Error.unlinkable(
                    "core func binding type mismatch for "
                            + imp.module() + "." + imp.name()
                            + ": module declares " + declared
                            + ", handle carries " + slot.type));
        }
        ExportFunction stored = slot.fn;
        WasmFunctionHandle handle = (Instance instance, long... args) -> stored.apply(args);
        return new ImportFunction(imp.module(), imp.name(), endiveType, handle);
    }

    private ImportFunction buildFuncImport(Import imp, FuncBinding binding, TypeSection types) {
        if (!(imp instanceof FunctionImport)) {
            throw new Error.Thrown(Error.unlinkable(
                    "expected function import for " + imp.module() + "." + imp.name()));
        }
        FunctionImport fi = (FunctionImport) imp;
        FunctionType endiveType = types.getType(fi.typeIndex());
        FuncType wasmcmType = binding.type();
        // Sanity check: the guest-supplied binding must match the declared type.
        if (!wasmcmType.equals(toWasmcm(endiveType))) {
            throw new Error.Thrown(Error.unlinkable(
                    "func binding type mismatch for " + imp.module() + "." + imp.name()));
        }

        long callbackId = binding.callbackId();
        FuncType sig = binding.type();
        WasmFunctionHandle handle = (Instance instance, long... args) -> {
            if (dispatch == null) {
                throw new WasmEngineException(
                        "no guest dispatcher registered; call registerGuestDispatch first");
            }
            List<Value> boxedArgs = unpackScalarArgs(sig.params(), args);
            Value[] rawResults = dispatch.invoke(callbackId, sig, boxedArgs);
            return packScalarResults(sig.results(), Arrays.asList(rawResults));
        };
        return new ImportFunction(imp.module(), imp.name(), endiveType, handle);
    }

    // -----------------------------------------------------------------
    // Type + value conversion.
    // -----------------------------------------------------------------

    private ExternalType describeImport(Import imp, TypeSection types) {
        if (imp instanceof FunctionImport) {
            FunctionImport fi = (FunctionImport) imp;
            return ExternalType.func(toWasmcm(types.getType(fi.typeIndex())));
        }
        if (imp instanceof MemoryImport) {
            MemoryImport mi = (MemoryImport) imp;
            int max = mi.limits().maximumPages();
            Optional<Long> maxOpt = max == run.endive.wasm.types.MemoryLimits.MAX_PAGES
                    ? Optional.empty() : Optional.of((long) max);
            return ExternalType.memory(new MemoryType(mi.limits().initialPages(), maxOpt, mi.limits().shared(), false));
        }
        if (imp instanceof TableImport) {
            TableImport ti = (TableImport) imp;
            long max = ti.limits().max();
            OptionalInt maxOpt = max >= run.endive.wasm.types.TableLimits.LIMIT_MAX
                    ? OptionalInt.empty() : OptionalInt.of((int) max);
            return ExternalType.table(new TableType(fromEndiveValType(ti.entryType()), (int) ti.limits().min(), maxOpt));
        }
        if (imp instanceof GlobalImport) {
            GlobalImport gi = (GlobalImport) imp;
            return ExternalType.global(new GlobalType(fromEndiveValType(gi.type()), gi.mutabilityType() == MutabilityType.Var));
        }
        throw new Error.Thrown(Error.unsupportedFeature(
                "unrecognized import kind: " + imp.getClass().getSimpleName()));
    }

    private ExternalType describeExport(WasmModule module, Export exp, TypeSection types) {
        switch (exp.exportType()) {
            case FUNCTION: {
                // Wasm function-index space: imported funcs come first, defined
                // funcs after. We resolve the export's target type by consulting
                // the appropriate side.
                ImportSection imports = module.importSection();
                int importedFuncs = 0;
                FunctionImport importedAtExpIdx = null;
                for (int j = 0, funcCursor = 0; j < imports.importCount(); j++) {
                    Import ij = imports.getImport(j);
                    if (ij.importType() == run.endive.wasm.types.ExternalType.FUNCTION) {
                        if (funcCursor == exp.index()) {
                            importedAtExpIdx = (FunctionImport) ij;
                        }
                        funcCursor++;
                        importedFuncs++;
                    }
                }
                int typeIdx;
                if (importedAtExpIdx != null) {
                    typeIdx = importedAtExpIdx.typeIndex();
                } else {
                    typeIdx = module.functionSection().getFunctionType(exp.index() - importedFuncs);
                }
                return ExternalType.func(toWasmcm(types.getType(typeIdx)));
            }
            case MEMORY:
                run.endive.wasm.types.MemoryLimits ml = module.memorySection()
                        .orElseThrow(() -> new Error.Thrown(Error.invalid("no memory section")))
                        .getMemory(exp.index()).limits();
                Optional<Long> memMax = ml.maximumPages() == run.endive.wasm.types.MemoryLimits.MAX_PAGES
                        ? Optional.empty() : Optional.of((long) ml.maximumPages());
                return ExternalType.memory(new MemoryType(ml.initialPages(), memMax, ml.shared(), false));
            case TABLE:
                run.endive.wasm.types.Table tbl = module.tableSection().getTable(exp.index());
                long tmax = tbl.limits().max();
                OptionalInt tmaxOpt = tmax >= run.endive.wasm.types.TableLimits.LIMIT_MAX
                        ? OptionalInt.empty() : OptionalInt.of((int) tmax);
                return ExternalType.table(new TableType(fromEndiveValType(tbl.elementType()), (int) tbl.limits().min(), tmaxOpt));
            case GLOBAL:
                run.endive.wasm.types.Global g = module.globalSection().getGlobal(exp.index());
                return ExternalType.global(new GlobalType(fromEndiveValType(g.valueType()), g.mutabilityType() == MutabilityType.Var));
            default:
                throw new Error.Thrown(Error.unsupportedFeature(
                        "unrecognized export kind: " + exp.exportType()));
        }
    }

    private static FuncType toWasmcm(FunctionType t) {
        List<ValType> params = new ArrayList<>(t.params().size());
        for (run.endive.wasm.types.ValType v : t.params()) {
            params.add(fromEndiveValType(v));
        }
        List<ValType> results = new ArrayList<>(t.returns().size());
        for (run.endive.wasm.types.ValType v : t.returns()) {
            results.add(fromEndiveValType(v));
        }
        return new FuncType(params, results);
    }

    private static ValType fromEndiveValType(run.endive.wasm.types.ValType v) {
        if (v.equals(run.endive.wasm.types.ValType.I32)) return ValType.I32;
        if (v.equals(run.endive.wasm.types.ValType.I64)) return ValType.I64;
        if (v.equals(run.endive.wasm.types.ValType.F32)) return ValType.F32;
        if (v.equals(run.endive.wasm.types.ValType.F64)) return ValType.F64;
        if (v.equals(run.endive.wasm.types.ValType.V128)) return ValType.V128;
        if (v.equals(run.endive.wasm.types.ValType.FuncRef)) return ValType.FUNCREF;
        if (v.equals(run.endive.wasm.types.ValType.ExternRef)) return ValType.EXTERNREF;
        // Fall through: treat all other GC ref shapes as externref for wire-level
        // interop. The guest CM runtime is the layer that enforces stricter
        // GC-heap-type identity.
        return ValType.EXTERNREF;
    }

    /** Encode a WasmCM {@link Value} list to Endive's flat {@code long[]}. */
    static long[] packScalarArgs(List<ValType> params, List<Value> args) {
        // v128 spans two slots; count total slot width.
        int width = 0;
        for (ValType t : params) width += (t == ValType.V128 ? 2 : 1);
        long[] out = new long[width];
        int idx = 0;
        for (int i = 0; i < params.size(); i++) {
            ValType t = params.get(i);
            Value v = args.get(i);
            switch (t) {
                case I32: out[idx++] = v.asI32(); break;
                case I64: out[idx++] = v.asI64(); break;
                case F32: out[idx++] = Float.floatToRawIntBits(v.asF32()); break;
                case F64: out[idx++] = Double.doubleToRawLongBits(v.asF64()); break;
                case V128: out[idx++] = v.v128Lo(); out[idx++] = v.v128Hi(); break;
                case FUNCREF: out[idx++] = v.funcrefId(); break;
                case EXTERNREF: out[idx++] = v.externrefId(); break;
            }
        }
        return out;
    }

    static long[] packScalarResults(List<ValType> results, List<Value> values) {
        return packScalarArgs(results, values);
    }

    static List<Value> unpackScalarResults(List<ValType> results, long[] raw) {
        return unpackScalarArgs(results, raw);
    }

    static List<Value> unpackScalarArgs(List<ValType> types, long[] raw) {
        List<Value> out = new ArrayList<>(types.size());
        int idx = 0;
        for (ValType t : types) {
            switch (t) {
                case I32: out.add(Value.i32((int) raw[idx++])); break;
                case I64: out.add(Value.i64(raw[idx++])); break;
                case F32: out.add(Value.f32(Float.intBitsToFloat((int) raw[idx++]))); break;
                case F64: out.add(Value.f64(Double.longBitsToDouble(raw[idx++]))); break;
                case V128: {
                    long lo = raw[idx++]; long hi = raw[idx++];
                    out.add(Value.v128(lo, hi));
                    break;
                }
                case FUNCREF: out.add(Value.funcref(raw[idx++])); break;
                case EXTERNREF: out.add(Value.externref(raw[idx++])); break;
            }
        }
        return Collections.unmodifiableList(out);
    }

    // -----------------------------------------------------------------
    // Handle store internals.
    // -----------------------------------------------------------------

    private static final class Slot<V> {
        V value;
        int generation;
        boolean live;

        Slot(V v) { this.value = v; this.live = true; }
    }

    private static final class Store<V> {
        private final ArrayList<Slot<V>> slots = new ArrayList<>();

        <K> Handle<K> insert(V v) {
            for (int i = 0; i < slots.size(); i++) {
                Slot<V> s = slots.get(i);
                if (!s.live) {
                    s.value = v;
                    s.live = true;
                    s.generation++;
                    return new Handle<>(i, s.generation);
                }
            }
            slots.add(new Slot<>(v));
            return new Handle<>(slots.size() - 1, 0);
        }

        <K> V get(Handle<K> h) {
            if (h == null) return null;
            int idx = h.index();
            if (idx < 0 || idx >= slots.size()) return null;
            Slot<V> s = slots.get(idx);
            if (!s.live || s.generation != h.generation()) return null;
            return s.value;
        }
    }

    private WasmModule requireModule(ModuleHandle m) {
        WasmModule v = moduleStore.get(Objects.requireNonNull(m).handle());
        if (v == null) throw new Error.Thrown(Error.invalidHandle());
        return v;
    }

    private Instance requireInstance(InstanceHandle i) {
        Instance v = instanceStore.get(Objects.requireNonNull(i).handle());
        if (v == null) throw new Error.Thrown(Error.invalidHandle());
        return v;
    }

    private FuncSlot requireFunc(FuncHandle f) {
        FuncSlot v = funcStore.get(Objects.requireNonNull(f).handle());
        if (v == null) throw new Error.Thrown(Error.invalidHandle());
        return v;
    }

    private Memory requireMemory(MemoryHandle m) {
        Memory v = memoryStore.get(Objects.requireNonNull(m).handle());
        if (v == null) throw new Error.Thrown(Error.invalidHandle());
        return v;
    }

    private TableInstance requireTable(TableHandle t) {
        TableInstance v = tableStore.get(Objects.requireNonNull(t).handle());
        if (v == null) throw new Error.Thrown(Error.invalidHandle());
        return v;
    }

    private GlobalInstance requireGlobal(GlobalHandle g) {
        GlobalInstance v = globalStore.get(Objects.requireNonNull(g).handle());
        if (v == null) throw new Error.Thrown(Error.invalidHandle());
        return v;
    }

    private static void checkMemRange(Memory mem, long offset, long length) {
        long end = offset + length;
        long cap = ((long) mem.pages()) * Memory.PAGE_SIZE;
        if (offset < 0 || length < 0 || end > cap) {
            throw new Error.Thrown(Error.trap(TrapCode.memoryOutOfBounds()));
        }
    }

    private static String safeMsg(Throwable t) {
        return t.getMessage() == null ? t.getClass().getSimpleName() : t.getMessage();
    }

    private static final class FuncSlot {
        final ExportFunction fn;
        final FuncType type;

        FuncSlot(ExportFunction fn, FuncType type) {
            this.fn = fn;
            this.type = type;
        }
    }
}
