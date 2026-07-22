package run.tegmentum.wasmcm.endive;

import java.util.List;
import java.util.Optional;

/**
 * Java equivalent of the Rust {@code HostEngine} trait — the shape of every
 * operation defined by {@code wit/core-engine.wit}.
 *
 * <p>Adapters (Endive today, Wasmtime-core / Chicory / … in the future)
 * implement this interface. Every method's contract matches the WIT function
 * of the same name. Failure is signaled by throwing {@link Error.Thrown};
 * successful operations return the plain value.</p>
 *
 * <p>By keeping the boundary Java-native, the surface can be tested against
 * multiple adapters through a common conformance harness (plan §22 /
 * ADR-002 §Consequences) without coupling either side to WIT bindings-in-Java
 * — those live in the guest.</p>
 */
public interface HostEngine {

    // -----------------------------------------------------------------
    // Capability query.
    // -----------------------------------------------------------------

    EngineCapabilities engineCapabilities();

    // -----------------------------------------------------------------
    // Modules.
    // -----------------------------------------------------------------

    ModuleHandle compile(byte[] bytes);

    List<Pair<ImportKey, ExternalType>> moduleImports(ModuleHandle m);

    List<Pair<String, ExternalType>> moduleExports(ModuleHandle m);

    // -----------------------------------------------------------------
    // Instances.
    // -----------------------------------------------------------------

    InstanceHandle instantiate(ModuleHandle m, List<ExternImport> imports);

    Optional<FuncHandle> instanceExportFunc(InstanceHandle i, String name);

    Optional<MemoryHandle> instanceExportMemory(InstanceHandle i, String name);

    Optional<TableHandle> instanceExportTable(InstanceHandle i, String name);

    Optional<GlobalHandle> instanceExportGlobal(InstanceHandle i, String name);

    // -----------------------------------------------------------------
    // Functions.
    // -----------------------------------------------------------------

    FuncType funcTypeOf(FuncHandle f);

    List<Value> call(FuncHandle f, List<Value> args);

    // -----------------------------------------------------------------
    // Memory.
    // -----------------------------------------------------------------

    MemoryType memoryTypeOf(MemoryHandle m);

    long memorySizePages(MemoryHandle m);

    long memoryGrow(MemoryHandle m, long deltaPages);

    byte[] memoryRead(MemoryHandle m, long offset, long length);

    void memoryWrite(MemoryHandle m, long offset, byte[] bytes);

    int memoryReadU8(MemoryHandle m, long offset);

    int memoryReadU16(MemoryHandle m, long offset);

    int memoryReadU32(MemoryHandle m, long offset);

    long memoryReadU64(MemoryHandle m, long offset);

    float memoryReadF32(MemoryHandle m, long offset);

    double memoryReadF64(MemoryHandle m, long offset);

    void memoryWriteU8(MemoryHandle m, long offset, int v);

    void memoryWriteU16(MemoryHandle m, long offset, int v);

    void memoryWriteU32(MemoryHandle m, long offset, int v);

    void memoryWriteU64(MemoryHandle m, long offset, long v);

    void memoryWriteF32(MemoryHandle m, long offset, float v);

    void memoryWriteF64(MemoryHandle m, long offset, double v);

    // -----------------------------------------------------------------
    // Tables.
    // -----------------------------------------------------------------

    TableType tableTypeOf(TableHandle t);

    int tableSize(TableHandle t);

    int tableGrow(TableHandle t, int delta, Value init);

    Value tableGet(TableHandle t, int index);

    void tableSet(TableHandle t, int index, Value v);

    // -----------------------------------------------------------------
    // Globals.
    // -----------------------------------------------------------------

    GlobalType globalTypeOf(GlobalHandle g);

    Value globalGet(GlobalHandle g);

    void globalSet(GlobalHandle g, Value v);

    // -----------------------------------------------------------------
    // Guest dispatcher registration (see docs/dispatcher-frame.md).
    // -----------------------------------------------------------------

    void registerGuestDispatch(InstanceHandle dispatcher, String exportName);

    /**
     * Simple pair record.
     */
    final class Pair<A, B> {
        private final A a;
        private final B b;

        public Pair(A a, B b) {
            this.a = a;
            this.b = b;
        }

        public A first() { return a; }
        public B second() { return b; }
    }
}
