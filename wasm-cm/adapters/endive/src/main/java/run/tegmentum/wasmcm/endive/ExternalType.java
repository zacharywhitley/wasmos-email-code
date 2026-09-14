package run.tegmentum.wasmcm.endive;

import java.util.Objects;

/**
 * External-kind discriminator. Mirrors the {@code external-type} variant of
 * {@code wit/core-engine.wit}.
 */
public final class ExternalType {

    public enum Kind { FUNC, MEMORY, TABLE, GLOBAL }

    private final Kind kind;
    private final FuncType func;
    private final MemoryType memory;
    private final TableType table;
    private final GlobalType global;

    private ExternalType(Kind kind, FuncType func, MemoryType memory, TableType table, GlobalType global) {
        this.kind = kind;
        this.func = func;
        this.memory = memory;
        this.table = table;
        this.global = global;
    }

    public Kind kind() { return kind; }
    public FuncType func() { return func; }
    public MemoryType memory() { return memory; }
    public TableType table() { return table; }
    public GlobalType global() { return global; }

    public static ExternalType func(FuncType f) {
        return new ExternalType(Kind.FUNC, Objects.requireNonNull(f), null, null, null);
    }

    public static ExternalType memory(MemoryType m) {
        return new ExternalType(Kind.MEMORY, null, Objects.requireNonNull(m), null, null);
    }

    public static ExternalType table(TableType t) {
        return new ExternalType(Kind.TABLE, null, null, Objects.requireNonNull(t), null);
    }

    public static ExternalType global(GlobalType g) {
        return new ExternalType(Kind.GLOBAL, null, null, null, Objects.requireNonNull(g));
    }
}
