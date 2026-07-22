package run.tegmentum.wasmcm.endive;

import java.util.Objects;

/**
 * External import binding. Mirrors the {@code extern-binding} variant of
 * {@code wit/core-engine.wit}. The {@code func} arm carries a
 * {@link FuncBinding}; the other arms carry borrowed handles into the adapter's
 * handle store.
 */
public final class ExternBinding {

    public enum Kind { FUNC, MEMORY, TABLE, GLOBAL }

    private final Kind kind;
    private final FuncBinding func;
    private final MemoryHandle memory;
    private final TableHandle table;
    private final GlobalHandle global;

    private ExternBinding(Kind kind, FuncBinding func, MemoryHandle memory, TableHandle table, GlobalHandle global) {
        this.kind = kind;
        this.func = func;
        this.memory = memory;
        this.table = table;
        this.global = global;
    }

    public Kind kind() { return kind; }
    public FuncBinding func() { return func; }
    public MemoryHandle memory() { return memory; }
    public TableHandle table() { return table; }
    public GlobalHandle global() { return global; }

    public static ExternBinding func(FuncBinding fb) {
        return new ExternBinding(Kind.FUNC, Objects.requireNonNull(fb), null, null, null);
    }

    public static ExternBinding memory(MemoryHandle m) {
        return new ExternBinding(Kind.MEMORY, null, Objects.requireNonNull(m), null, null);
    }

    public static ExternBinding table(TableHandle t) {
        return new ExternBinding(Kind.TABLE, null, null, Objects.requireNonNull(t), null);
    }

    public static ExternBinding global(GlobalHandle g) {
        return new ExternBinding(Kind.GLOBAL, null, null, null, Objects.requireNonNull(g));
    }
}
